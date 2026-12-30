//! What the demo radio transmits, by frequency. Every signal repeats on a fixed UTC schedule, so
//! something shows up within ~5–20 s wherever there is a scene.

use sdr_ch_adsb::synth as adsb;
use sdr_ch_ais::synth as ais;
use sdr_ch_ism::decoders::synth as ism;
use sdr_ch_lora::meshtastic::synth as mesh;
use sdr_ch_lora::phy::synth::Tx;
use sdr_ch_packets::phy::synth as phy;
use sdr_ch_packets::{homeauto, orion, wisun, wmbus, zwave};
use sdr_core::Complex32;
use std::f64::consts::{PI, TAU};

pub mod everywhere;

/// One signal as amplitude and frequency (Hz, relative to its carrier) at `rate`; an empty track
/// means 0 Hz / full amplitude. Values in between samples are interpolated.
pub struct Track {
    pub rate: f64,
    pub freq: Vec<f32>,
    pub amp: Vec<f32>,
}

impl Track {
    pub fn fm(rate: f64, freq: Vec<f32>) -> Self {
        Self {
            rate,
            freq,
            amp: Vec::new(),
        }
    }
    pub fn am(rate: f64, amp: Vec<f32>) -> Self {
        Self {
            rate,
            freq: Vec::new(),
            amp,
        }
    }
    pub fn samples(&self) -> usize {
        self.freq.len().max(self.amp.len())
    }
    pub fn duration(&self) -> f64 {
        self.samples() as f64 / self.rate
    }
}

/// Schedule period (s) and the bursts in it: (start within the period in s, track).
pub type Schedule = (f64, Vec<(f64, Track)>);

/// A transmitter at `hz`. Its tracks are built the first time it is inside the span.
pub struct Emitter {
    pub hz: f64,
    pub half_bw: f64,
    pub level: f32,
    pub build: Box<dyn Fn() -> Schedule + Send>,
    pub built: Option<Schedule>,
    pub phase: u32,
}

fn emitter(
    hz: f64,
    half_bw: f64,
    level: f32,
    build: impl Fn() -> Schedule + Send + 'static,
) -> Emitter {
    Emitter {
        hz,
        half_bw,
        level,
        build: Box::new(build),
        built: None,
        phase: 0,
    }
}

/// A track that plays continuously (its first sample is repeated at the end to close the loop).
fn looped(mut t: Track) -> Schedule {
    let period = t.duration();
    for v in [&mut t.freq, &mut t.amp] {
        if let Some(&first) = v.first() {
            v.push(first);
        }
    }
    (period, vec![(0.0, t)])
}

/// Small deterministic PRNG for the content.
struct Rng(u64);
impl Rng {
    fn f(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.f()
    }
}

// ---------- Audio and keying ----------

/// Four chords, eight plucked notes each, with a soft pad and bass; peak ≈ 1. Loops cleanly.
fn music(seed: u64, secs: f64, rate: f64) -> Vec<f32> {
    const CHORDS: [[f64; 3]; 4] = [
        [0.0, 4.0, 7.0],
        [-3.0, 0.0, 4.0],
        [-7.0, -3.0, 0.0],
        [-5.0, -1.0, 2.0],
    ];
    let root = 220.0 * 2f64.powf((seed % 7) as f64 / 12.0);
    let hz = |semi: f64| root * 2f64.powf(semi / 12.0);
    let (chord_s, note_s) = (secs / 4.0, secs / 32.0);
    let pattern = [0usize, 1, 2, 1, 0, 2, 1, 2];
    (0..(secs * rate) as usize)
        .map(|i| {
            let t = i as f64 / rate;
            let (c, tc) = ((t / chord_s) as usize % 4, t % chord_s);
            let (n, tn) = ((t / note_s) as usize, t % note_s);
            let fade = (tc / 0.05).min((chord_s - tc) / 0.05).min(1.0);
            let ch = CHORDS[(c + seed as usize) % 4];
            let f = 2.0 * hz(ch[pattern[(n + seed as usize) % 8]]);
            let pluck = (-tn * 7.0).exp()
                * ((TAU * f * tn).sin() + 0.3 * (2.0 * TAU * f * tn).sin())
                * (tn / 0.005).min(1.0);
            let pad: f64 = ch.iter().map(|&s| (TAU * hz(s) * t).sin()).sum::<f64>() / 3.0;
            let bass = (TAU * hz(ch[0]) / 2.0 * t).sin();
            (fade * (0.45 * pluck + 0.3 * pad + 0.25 * bass)) as f32
        })
        .collect()
}

/// Voice-like audio: voiced syllables (pitch with formants) separated by short pauses; peak 1.
fn voice(seed: u64, secs: f64, rate: f64) -> Vec<f32> {
    let mut r = Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) | 1);
    let base = r.range(100.0, 190.0);
    let mut out = Vec::with_capacity((secs * rate) as usize);
    let mut ph = 0.0;
    while (out.len() as f64) < secs * rate {
        let len = (r.range(0.12, 0.3) * rate) as usize;
        if r.f() < 0.15 {
            out.extend(std::iter::repeat_n(0.0, len));
            continue;
        }
        let (f1, f2) = (r.range(300.0, 850.0), r.range(900.0, 2300.0));
        let (p0, p1) = (base * r.range(0.9, 1.2), base * r.range(0.8, 1.1));
        let weights: Vec<f64> = (1..=30)
            .map(|k| {
                let f = k as f64 * (p0 + p1) / 2.0;
                if f > 3400.0 {
                    0.0
                } else {
                    (-((f - f1) / 180.0).powi(2)).exp()
                        + 0.6 * (-((f - f2) / 250.0).powi(2)).exp()
                        + 0.04
                }
            })
            .collect();
        for i in 0..len {
            let u = i as f64 / len as f64;
            ph = (ph + (p0 + (p1 - p0) * u) / rate) % 1.0;
            let s: f64 = weights
                .iter()
                .enumerate()
                .filter(|(_, w)| **w > 0.0)
                .map(|(k, w)| w * (TAU * (k + 1) as f64 * ph).sin())
                .sum();
            out.push((s * (PI * u).sin().powf(0.7)) as f32);
        }
    }
    let peak = out.iter().fold(1e-9f32, |m, s| m.max(s.abs()));
    out.iter_mut().for_each(|s| *s /= peak);
    out.truncate((secs * rate) as usize);
    out
}

const MORSE: &[(char, &str)] = &[
    ('A', ".-"),
    ('B', "-..."),
    ('C', "-.-."),
    ('D', "-.."),
    ('E', "."),
    ('F', "..-."),
    ('G', "--."),
    ('H', "...."),
    ('I', ".."),
    ('J', ".---"),
    ('K', "-.-"),
    ('L', ".-.."),
    ('M', "--"),
    ('N', "-."),
    ('O', "---"),
    ('P', ".--."),
    ('Q', "--.-"),
    ('R', ".-."),
    ('S', "..."),
    ('T', "-"),
    ('U', "..-"),
    ('V', "...-"),
    ('W', ".--"),
    ('X', "-..-"),
    ('Y', "-.--"),
    ('Z', "--.."),
    ('0', "-----"),
    ('1', ".----"),
    ('2', "..---"),
    ('3', "...--"),
    ('4', "....-"),
    ('5', "....."),
    ('6', "-...."),
    ('7', "--..."),
    ('8', "---.."),
    ('9', "----."),
    ('/', "-..-."),
];

/// Keyed carrier envelope for `text` at `wpm`, 1 kHz rate with 5 ms edges, ending with a word gap.
fn morse(text: &str, wpm: f64) -> Track {
    let mut units: Vec<bool> = Vec::new();
    for word in text.split_whitespace() {
        for c in word.chars() {
            let code = MORSE
                .iter()
                .find(|m| m.0 == c.to_ascii_uppercase())
                .map_or("", |m| m.1);
            for e in code.chars() {
                units.extend(std::iter::repeat_n(true, if e == '-' { 3 } else { 1 }));
                units.push(false);
            }
            units.extend([false; 2]);
        }
        units.extend([false; 4]);
    }
    let rate = 1000.0;
    let per = (1.2 / wpm * rate) as usize;
    let raw: Vec<f32> = units
        .iter()
        .flat_map(|&on| std::iter::repeat_n(on as u8 as f32, per))
        .collect();
    let amp = (0..raw.len())
        .map(|i| raw[i.saturating_sub(4)..=i].iter().sum::<f32>() / 5.0)
        .collect();
    Track::am(rate, amp)
}

/// NRZ 2-FSK: `true` bits at +`dev` Hz.
fn nrz(bits: &[bool], baud: f64, rate: f64, dev: f32) -> Vec<f32> {
    let n = (bits.len() as f64 * rate / baud) as usize;
    (0..n)
        .map(|i| {
            if bits[(i as f64 * baud / rate) as usize] {
                dev
            } else {
                -dev
            }
        })
        .collect()
}

/// Instantaneous frequency (Hz) of a constant-envelope baseband signal.
fn iq_to_freq(iq: &[Complex32], rate: f64) -> Vec<f32> {
    let k = (rate / TAU) as f32;
    let mut prev = Complex32::new(1.0, 0.0);
    iq.iter()
        .map(|&x| {
            let f = (x * prev.conj()).arg() * k;
            prev = x;
            f
        })
        .collect()
}

/// Bursts of `make(k)` every `every` s, starting at `first`, in a period of `period` s.
fn every(period: f64, first: f64, step: f64, make: impl Fn(usize) -> Track) -> Schedule {
    let n = ((period - first) / step).ceil() as usize;
    (
        period,
        (0..n).map(|k| (first + k as f64 * step, make(k))).collect(),
    )
}

// ---------- Scenes ----------

pub fn all() -> Vec<Emitter> {
    let mut v = Vec::new();
    fm_band(&mut v);
    voice_bands(&mut v);
    hf(&mut v);
    wspr_beacons(&mut v);
    v.extend([
        aprs(),
        cubesat_2m(),
        cubesat_70cm(),
        funcube(),
        cubesat_437(),
        pager(),
        tone_calls(),
        end_of_train(),
        dmr_repeater(),
        dpmr446(),
        navtex(),
        dsc_calls(),
        weather_alert(),
        the_buzzer(),
        rtty(),
        rtty_contest(),
        psk(14.071e6, 31.25, "CQ CQ de OZ1RST OZ1RST pse k\n"),
        psk(14.0716e6, 62.5, "OZ7PSK de DL2ABC: tnx for the QSO, 73\n"),
        pskr(),
        time_signal(),
        selcal_call(),
        p25_conventional(),
        ysf_repeater(),
        dstar_repeater(),
        m17_station(),
        lora(),
        unknown_fsk(),
        noaa_apt(),
        amateur_tv(),
        fpv_video(),
        lora_control_link(),
    ]);
    v.extend(fhss_control_link());
    v.extend(tier3_site());
    v.extend(capplus_site());
    v.extend(p25_site());
    ism_devices(&mut v);
    v.extend(smart_home());
    v.push(drone());
    v.extend(dect_bases());
    digital_tv(&mut v);
    v.extend(ais_ships());
    v.push(sonde());
    v.push(dfm_sonde());
    v.push(m10_sonde());
    v.push(distress_beacon());
    v.push(iridium_ring_alerts());
    v.extend(navaids());
    v.push(gsm_cell());
    v.push(tetra_cell());
    v.push(room_bug(142.35e6, 0.02));
    v.push(room_bug(284.7e6, 0.005));
    v.push(tetra_handset());
    v.extend(aircraft());
    v.extend(uat_aircraft());
    v.extend(datalink());
    // Reykjavik (3) on 8977 and 11184 kHz, Shannon (7) on 8942 kHz: two in one 8 MHz capture.
    v.extend([hfdl(8.977e6, 3, 1.0), hfdl(11.184e6, 3, 1.0), hfdl(8.942e6, 7, 2.5)]);
    v.extend(pictures());
    v
}

/// FM broadcast 88–108 MHz, and around 100 MHz the teaching set of the original demo band:
/// NFM beeps at 99.85, AM at 99.65, a USB two-tone at 100.35 and Morse "RUST" at 100.42 MHz.
fn fm_band(v: &mut Vec<Emitter>) {
    for (k, mhz) in [
        88.6, 90.8, 93.1, 95.4, 97.9, 99.1, 101.3, 102.9, 104.6, 106.2, 107.5,
    ]
    .into_iter()
    .enumerate()
    {
        let level = [0.12, 0.05, 0.2, 0.08, 0.15][k % 5];
        v.push(emitter(mhz * 1e6, 100e3, level, move || {
            let rate = 32_000.0;
            looped(Track::fm(
                rate,
                music(k as u64 + 1, 8.0, rate)
                    .into_iter()
                    .map(|a| a * 60e3)
                    .collect(),
            ))
        }));
    }
    v.push(emitter(100.2e6, 100e3, 0.12, || {
        looped(Track::fm(
            MPX_RATE,
            stereo_mpx().into_iter().map(|a| a * 75e3).collect(),
        ))
    }));
    v.push(emitter(99.85e6, 6e3, 0.08, || {
        let rate = 16_000.0;
        looped(Track::fm(
            rate,
            (0..(0.6 * rate) as usize)
                .map(|i| {
                    if i < (0.3 * rate) as usize {
                        2.5e3 * (TAU * 1000.0 * i as f64 / rate).sin() as f32
                    } else {
                        0.0
                    }
                })
                .collect(),
        ))
    }));
    v.push(emitter(99.65e6, 5e3, 0.1, || {
        let rate = 16_000.0;
        looped(Track::am(
            rate,
            (0..rate as usize)
                .map(|i| {
                    let tone = if i < rate as usize / 2 { 800.0 } else { 1200.0 };
                    1.0 + 0.6 * (TAU * tone * i as f64 / rate).sin() as f32
                })
                .collect(),
        ))
    }));
    for tone in [700.0, 1500.0] {
        v.push(emitter(100.35e6 + tone, 100.0, 0.05, || {
            looped(Track::am(1.0, vec![1.0, 1.0]))
        }));
    }
    // 40 units × 75 ms = 3 s, as in the original demo recording (16 WPM).
    v.push(emitter(100.42e6, 100.0, 0.08, || {
        looped(morse("RUST", 16.0))
    }));
}

const MPX_RATE: f64 = 190_000.0;

/// Stereo multiplex at 190 kS/s (160 samples per RDS bit): L+R, 19 kHz pilot, L−R on 38 kHz and
/// RDS with PS "RUSTSDR", a RadioText and a TMC traffic message (location table 1, so a demo
/// place number). 80 RDS groups (7.0 s) long, so it loops seamlessly.
fn stereo_mpx() -> Vec<f32> {
    let pi = 0xD3A2u16;
    let b0 = (10 << 5) | (1 << 10);
    let (ps, rt) = (b"RUSTSDR ", b"Welcome to the RustSDR demo     ");
    let mut groups = Vec::new();
    for k in 0..16u16 {
        for s in 0..4u16 {
            groups.push([
                pi,
                b0 | s,
                0xE0CD,
                u16::from_be_bytes([ps[s as usize * 2], ps[s as usize * 2 + 1]]),
            ]);
        }
        let s = (k % 8) as usize;
        let w = |o: usize| u16::from_be_bytes([rt[s * 4 + o], rt[s * 4 + o + 1]]);
        // Each RadioText segment goes twice; one copy of four makes room for the TMC
        // announcement (3A: 8A carries ALERT-C, table 1) and two messages: stationary traffic for
        // at least 1 hour at place 12345 and 2 more, and in two groups queuing traffic at up to
        // 20 km/h at place 23456 and 1 more (quantifier 4), drive carefully (supplementary 12).
        groups.push(match k {
            6 => [pi, (3 << 12) | b0 | 0x10, 1 << 6, 0xCD46],
            7 => [pi, (8 << 12) | b0 | 0x08 | 3, (2 << 11) | 101, 12345],
            10 => [pi, (8 << 12) | b0 | 1, 0x8000 | (1 << 11) | 108, 23456],
            11 => [pi, (8 << 12) | b0 | 1, 0x4000 | 0x423, 0x0600],
            _ => [pi, (2 << 12) | b0 | s as u16, w(0), w(2)],
        });
    }
    let rds = sdr_dsp::rds::modulate(&groups, MPX_RATE, 0.05);
    let secs = rds.len() as f64 / MPX_RATE;
    let (l, r) = (music(3, secs, MPX_RATE), music(5, secs, MPX_RATE));
    (0..rds.len())
        .map(|i| {
            let p = TAU * 19_000.0 * i as f64 / MPX_RATE;
            let (sum, diff) = ((l[i] + r[i]) / 2.0, (l[i] - r[i]) / 2.0);
            0.42 * sum + 0.42 * diff * (2.0 * p).sin() as f32 + 0.09 * p.sin() as f32 + rds[i]
        })
        .collect()
}

/// Airband AM (118–137 MHz), marine channel 16 / 12 NFM and PMR446 NFM with CTCSS.
fn voice_bands(v: &mut Vec<Emitter>) {
    let rate = 16_000.0;
    // (MHz, AM?, CTCSS Hz, seed, period s, first burst s, burst length s)
    let list: [(f64, bool, f64, u64, f64, f64, f64); 8] = [
        (118.105, true, 0.0, 1, 11.0, 1.0, 3.5),
        (121.5, true, 0.0, 2, 23.0, 6.0, 4.0),
        (119.905, true, 0.0, 3, 13.0, 5.0, 4.5),
        (127.825, true, 0.0, 4, 9.0, 0.0, 9.0),
        (156.8, false, 0.0, 5, 15.0, 2.0, 5.0),
        (156.6, false, 0.0, 6, 17.0, 9.0, 4.0),
        (446.00625, false, 88.5, 7, 12.0, 3.0, 4.0),
        (446.03125, false, 67.0, 8, 14.0, 8.0, 3.5),
    ];
    for (mhz, am, ctcss, seed, period, first, len) in list {
        let level = if am { 0.06 } else { 0.08 };
        v.push(emitter(mhz * 1e6, 6e3, level, move || {
            let a = voice(seed, len, rate);
            let t = if am {
                Track::am(rate, a.iter().map(|s| 1.0 + 0.8 * s).collect())
            } else {
                Track::fm(
                    rate,
                    a.iter()
                        .enumerate()
                        .map(|(i, s)| {
                            2.5e3 * (0.85 * s + 0.15 * (TAU * ctcss * i as f64 / rate).sin() as f32)
                        })
                        .collect(),
                )
            };
            if len >= period {
                looped(t)
            } else {
                (period, vec![(first, t)])
            }
        }));
    }
}

/// Shortwave: Morse at 7.030/7.0255 MHz, JS8 at 7.078/14.078 MHz, FT8 at 7.074/14.074 MHz and
/// WSPR beacons on 14.0956 MHz.
fn hf(v: &mut Vec<Emitter>) {
    v.push(emitter(7.030e6, 100.0, 0.03, || {
        let t = morse("CQ CQ CQ DE OZ1RST OZ1RST K", 20.0);
        let period = t.duration() + 3.0;
        (period, vec![(0.0, t)])
    }));
    v.push(emitter(7.0255e6, 100.0, 0.015, || {
        looped(morse("TEST DL5ABC DL5ABC TEST", 26.0))
    }));
    // A third CW station for the skimmer.
    v.push(emitter(7.0215e6, 100.0, 0.02, || {
        let t = morse("CQ CQ DE SM5AAA SM5AAA K", 24.0);
        (t.duration() + 2.0, vec![(0.0, t)])
    }));
    // JS8 (USB, UTC-aligned 15 s periods) on 40 and 20 m. (audio Hz, call, grid, text): each
    // frame goes out in its own period, both stations at once.
    for dial in [7.078e6, 14.078e6] {
        for (f0, call, grid, text) in [
            (1_250.0, "OZ1RST", "JO65", "CQ CQ CQ"),
            (
                1_720.0,
                "DL2XYZ",
                "JO62",
                "OZ1RST: HELLO FROM THE RUSTSDR DEMO",
            ),
            // A directed message to the UI tests' callsign: fills the JS8 inbox and a reply preview.
            (2_150.0, "DL2XYZ", "JO62", "OZ7TST MSG HI"),
        ] {
            v.push(emitter(dial + f0, 60.0, 0.004, move || {
                let mode = js8::Submode::Normal;
                let frames = js8::build_frames(text, call, grid, None, mode);
                let period = 15.0 * (frames.len() + 1) as f64;
                let bursts = frames
                    .iter()
                    .enumerate()
                    .map(|(k, f)| {
                        (
                            15.0 * k as f64 + mode.start_s(),
                            js8_track(&f.tones(mode), mode),
                        )
                    })
                    .collect();
                (period, bursts)
            }));
        }
    }
    // FT8 on 40 and 20 m: a short contact and two CQs in a 60 s cycle. (audio Hz, [(period, text)])
    for dial in [7.074e6, 14.074e6] {
        for (f0, msgs) in [
            (
                1_200.0,
                &[(0, "CQ OZ1RST JO65"), (2, "DL2ABC OZ1RST -12")][..],
            ),
            (
                900.0,
                &[(1, "OZ1RST DL2ABC JO62"), (3, "OZ1RST DL2ABC R-08")][..],
            ),
            (1_850.0, &[(0, "CQ SM5XYZ JO89"), (2, "CQ G4ABC IO91")][..]),
        ] {
            v.push(emitter(dial + f0, 60.0, 0.004, move || {
                let mode = ft8::Mode::Ft8;
                let bursts = msgs
                    .iter()
                    .map(|&(k, text)| {
                        let tones = mode.encode(&ft8::pack(text).expect("valid FT8 message"));
                        let iq = ft8::modem::waveform(&tones, mode, 0.0, 1000.0);
                        let amp = iq.iter().map(|x| x.norm()).collect();
                        (
                            15.0 * k as f64 + mode.start_s(),
                            Track {
                                rate: 1000.0,
                                freq: iq_to_freq(&iq, 1000.0),
                                amp,
                            },
                        )
                    })
                    .collect();
                (60.0, bursts)
            }));
        }
    }
}

/// WSPR beacons on the 20 m dial 14.0956 MHz (USB), in real 2-minute slots on even UTC minutes:
/// (call, grid, dBm, audio Hz, drift Hz over the transmission, level, slots of a 4-minute cycle).
fn wspr_beacons(v: &mut Vec<Emitter>) {
    const DIAL: f64 = 14.0956e6;
    for (call, grid, dbm, f0, drift, level, slots) in [
        ("DL1ABC", "JO62", 37, 1_455.0, 0.0, 0.0003, &[0, 1][..]),
        ("G4XYZ", "IO91", 23, 1_512.0, 1.5, 0.0001, &[0][..]),
        ("F5ABC", "JN18", 30, 1_538.0, 0.0, 0.00005, &[1][..]),
        ("SM6DEF", "JO57", 20, 1_571.0, -1.0, 0.00003, &[0, 1][..]),
    ] {
        v.push(emitter(DIAL + f0, 10.0, level, move || {
            let tones = wspr::fec::tones(wspr::pack(call, grid, dbm).expect("valid WSPR message"));
            // 64 track samples per symbol.
            let per = 64;
            let rate = wspr::decode::SPACING_HZ * per as f64;
            let n = tones.len() * per;
            let freq: Vec<f32> = (0..n)
                .map(|i| {
                    let s = i / per;
                    ((tones[s] as f64 - 1.5) * wspr::decode::SPACING_HZ
                        + drift * (s as f64 - 81.0) / 162.0) as f32
                })
                .collect();
            let amp: Vec<f32> = (0..n)
                .map(|i| (i.min(n - 1 - i) as f32 / 5.0).min(1.0))
                .collect();
            let bursts = slots
                .iter()
                .map(|&k| {
                    (
                        120.0 * k as f64 + wspr::decode::START_S,
                        Track {
                            rate,
                            freq: freq.clone(),
                            amp: amp.clone(),
                        },
                    )
                })
                .collect();
            (240.0, bursts)
        }));
    }
}

/// 8-FSK frequency track at 1 kHz with 5 ms amplitude ramps; tone 0 at 0 Hz.
fn js8_track(tones: &[u8], mode: js8::Submode) -> Track {
    let rate = 1000.0;
    let per = (mode.nsps() as f64 / 12.0) as usize;
    let freq: Vec<f32> = tones
        .iter()
        .flat_map(|&t| std::iter::repeat_n((t as f64 * mode.baud()) as f32, per))
        .collect();
    let n = freq.len();
    let amp = (0..n)
        .map(|i| (i.min(n - 1 - i) as f32 / 5.0).min(1.0))
        .collect();
    Track { rate, freq, amp }
}

/// APRS on 144.800 MHz: positions around Copenhagen, a status and a message, one every 8 s.
fn aprs() -> Emitter {
    use sdr_ch_aprs::synth::{afsk_audio, frame};
    emitter(144.8e6, 6e3, 0.06, || {
        let packets = [
            ("OZ1RST-9", "!5540.80N/01234.20E>RustSDR demo mobile"),
            ("OZ7DEM", ">RustSDR demo station on the air"),
            ("OZ2WX-13", "=5539.20N/01236.50E-QTH Amager"),
            ("OZ1RST-9", ":OZ7DEM   :Hello from the demo radio{01"),
        ];
        let rate = 48_000.0;
        every(32.0, 1.0, 8.0, |k| {
            let (from, info) = packets[k % packets.len()];
            Track::fm(
                rate,
                afsk_audio(&frame(from, "APRS", &["WIDE1-1"], info), rate as f32)
                    .into_iter()
                    .map(|a| a * 6_000.0)
                    .collect(),
            )
        })
    })
}

/// A cubesat beacon on 145.900 MHz: AX.25 at 1200 Bd AFSK every 10 s (Doppler not simulated).
fn cubesat_2m() -> Emitter {
    use sdr_ch_aprs::synth::{afsk_audio, frame};
    emitter(145.9e6, 6e3, 0.05, || {
        let rate = 48_000.0;
        every(30.0, 2.0, 10.0, |k| {
            let info = format!("RustSDR demo cubesat: battery 7.{k} V, 21 C");
            Track::fm(rate, afsk_audio(&frame("RS0SAT", "CQ", &[], &info), rate as f32).into_iter().map(|a| a * 6_000.0).collect())
        })
    })
}

/// A cubesat on 436.500 MHz: AX.25 at 9600 Bd G3RUH, then a GOMspace AX100 frame, then a
/// "CCSDS Concatenated" frame at 9600 Bd BPSK, every 30 s.
fn cubesat_70cm() -> Emitter {
    use sdr_ch_cubesat::synth::{ax100, bpsk_ccsds, g3ruh};
    emitter(436.5e6, 10e3, 0.05, || {
        let rate = 96_000.0;
        let fm = |x: Vec<f32>| Track::fm(rate, x.into_iter().map(|v| v * 3_000.0).collect());
        let tlm = sdr_ch_aprs::synth::frame("RS1SAT", "TLM", &[], "RustSDR demo cubesat telemetry");
        let mut ccsds = b"RustSDR demo CCSDS frame ".repeat(5);
        ccsds.truncate(114);
        let bpsk = Track::am(rate, bpsk_ccsds(&ccsds, 9600.0, rate).iter().map(|c| c.re).collect());
        (30.0, vec![(1.0, fm(g3ruh(&tlm, 9600.0, rate))), (16.0, fm(ax100(b"\x01\x02CSP demo payload", 9600.0, rate))), (24.0, bpsk)])
    })
}

/// More cubesat framings on 437.150 MHz, every 40 s: USP and GEOSCAN at 9600 Bd, Mobitex at
/// 4800 Bd, a SMOG-P AO-40 short frame at 2500 Bd, a SMOG-P signalling frame at 1250 Bd, a
/// BEESAT-1 style Mobitex frame at 4800 Bd and a SMOG-P AO-40 short frame at 12500 Bd, all FSK.
fn cubesat_437() -> Emitter {
    use sdr_ch_cubesat::{geoscan, mobitex, smogp, synth};
    emitter(437.15e6, 10e3, 0.05, || {
        let rate = 96_000.0;
        let fm = |x: Vec<f32>, dev: f32| Track::fm(rate, x.into_iter().map(|v| v * dev).collect());
        let ax = sdr_ch_aprs::synth::frame("RS3USP", "CQ", &[], "RustSDR demo USP beacon");
        let mut smog = [0u8; 128];
        for (d, b) in smog.iter_mut().zip(b"RustSDR demo SMOG-P style frame ".iter().cycle()) {
            *d = *b;
        }
        (
            40.0,
            vec![
                (1.0, fm(synth::usp(&ax[..ax.len() - 2], 9600.0, rate), 3_000.0)),
                (6.0, fm(synth::fsk_bytes(&geoscan::frame(&[0x47; 64]), 9600.0, rate), 3_000.0)),
                (10.0, fm(synth::fsk_bytes(&mobitex::encode(b"RS4MBX", b"RustSDR demo Mobitex block"), 4800.0, rate), 2_000.0)),
                (16.0, fm(synth::ao40_short(&smog, 2500.0, rate), 2_000.0)),
                (21.0, fm(synth::fsk_bytes(&smogp::encode_signalling(&[0x5A; 64]), 1250.0, rate), 2_000.0)),
                (23.0, fm(synth::fsk_bytes(&mobitex::encode_with(0x0EF0, None, b"RustSDR demo BEESAT-1 block"), 4800.0, rate), 2_000.0)),
                (26.0, fm(synth::ao40_short(&smog, 12500.0, rate), 4_000.0)),
            ],
        )
    })
}

/// A FUNcube-style beacon on 145.935 MHz: one AO-40 FEC block at 1200 Bd differential BPSK
/// (about 4.3 s) every 20 s, clear of the 145.900 MHz beacon's bursts.
fn funcube() -> Emitter {
    emitter(145.935e6, 1.5e3, 0.05, || {
        let rate = 48_000.0;
        let mut data = [0u8; 256];
        for (d, b) in data.iter_mut().zip(b"RustSDR demo FUNcube-style telemetry block".iter().cycle()) {
            *d = *b;
        }
        let bpsk = sdr_ch_cubesat::synth::dbpsk_ao40(&data, rate);
        (20.0, vec![(8.0, Track::am(rate, bpsk.iter().map(|c| c.re).collect()))])
    })
}

/// A DMR repeater on 438.6125 MHz, colour code 1: every 30 s a talkgroup call on slot 1 with
/// talker alias and GPS, then a text message and a private (encrypted) call on slot 2.
fn dmr_repeater() -> Emitter {
    use sdr_ch_dmr::synth::*;
    emitter(438.6125e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let group = DmrCall {
            cc: 1,
            // Made-up radio IDs above RadioID.net's 7-digit range, so they never name a real amateur.
            src: 16_000_101,
            dst: 238,
            group: true,
            encrypted: false,
            alias: Some("OZ1RST Demo".into()),
            gps: Some((55.6761, 12.5683)),
            superframes: 12,
        };
        let private = DmrCall {
            cc: 1,
            src: 16_000_202,
            dst: 16_000_101,
            group: false,
            encrypted: true,
            alias: None,
            gps: None,
            superframes: 6,
        };
        every(30.0, 2.0, 12.0, |k| {
            let d = if k == 0 {
                dmr_bs(1, &dmr_voice(&group, 7), &[])
            } else {
                let mut s2 = dmr_sms(1, 16_000_202, 16_000_101, false, "RustSDR demo: QSY 145.500?");
                s2.extend(vec![dmr_idle(1); 6]);
                s2.extend(dmr_voice(&private, 9));
                dmr_bs(1, &[], &s2)
            };
            Track::fm(rate, fsk4(&d, 4800.0, DEV_DMR, rate))
        })
    })
}

/// Trunked systems repeat every 18 s: a whole number of DMR slot pairs (60 ms) and P25 TSDUs (75 ms).
const TRUNK_PERIOD: f64 = 18.0;

/// A DMR Tier III site, system code 0x528D ("small 37/3"), colour code 1: the control channel
/// (TSCC) on 438.6375 MHz sends C_ALOHA and C_BCAST with C_SYS_Parms in the CACH. At 3 s TG 9
/// gets an absolute-frequency grant to LPCN 5 (438.6625 MHz, slot 2), repeated for late entry
/// every second while the call lasts; the payload channel carries the call and P_CLEAR. The TSCC
/// carrier's second slot carries an LRRP position report from radio 2380101 at 12 s.
fn tier3_site() -> [Emitter; 2] {
    use sdr_ch_dmr::synth::*;
    const SYS: u16 = 0x528D;
    const PAYLOAD_HZ: f64 = 438.6625e6;
    let tscc = emitter(438.6375e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let pairs = (TRUNK_PERIOD / 0.06).round() as usize;
        let at = |t: f64| (t / 0.06) as usize;
        let mut s1: Vec<Vec<bool>> = (0..pairs)
            .map(|k| {
                if k % 8 == 4 {
                    let mut b = [0x80 | 0x28, 0, 0, 0x08, 0, 0, 0, 0, 0x10, 0];
                    b[5..7].copy_from_slice(&SYS.to_be_bytes());
                    dmr_csbk(1, &b)
                } else {
                    dmr_csbk(1, &tier3_aloha(SYS))
                }
            })
            .collect();
        let grant = dmr_mbc(1, &tier3_grant(0x31, 4095, 2, false, 9, 2_380_101), &cg_ap(0x31, 1, 5, PAYLOAD_HZ, PAYLOAD_HZ - 7.6e6));
        s1.splice(at(3.0)..at(3.0) + 2, grant);
        for t in [4.0, 5.0, 6.0, 7.0, 8.0] {
            s1[at(t)] = dmr_csbk(1, &tier3_grant(0x31, 5, 2, true, 9, 2_380_101));
        }
        let ip = ipv4_udp(radio_ip(2_380_101), [12, 0, 0, 100], 4001, 4001, &lrrp_location((2026, 12, 13, 10, 15, 30), 55.6761, 12.5683, 90.0));
        let mut s2 = vec![dmr_idle(1); pairs];
        let data = dmr_ip_data(1, 2_380_101, 100, false, &ip);
        s2.splice(at(12.0)..at(12.0) + data.len(), data);
        let d = dmr_bs_slc(1, &s1, &s2, &[sys_parms_slc(true, SYS, 100)]);
        looped(Track::fm(rate, fsk4(&d, 4800.0, DEV_DMR, rate)))
    });
    let payload = emitter(PAYLOAD_HZ, 6e3, 0.08, || {
        let rate = 48_000.0;
        let call = DmrCall {
            cc: 1,
            src: 2_380_101,
            dst: 9,
            group: true,
            encrypted: false,
            alias: Some("OZ1RST Demo".into()),
            gps: None,
            superframes: 14,
        };
        let mut s2 = dmr_voice(&call, 21);
        s2.extend(vec![dmr_csbk(1, &tier3_clear()); 3]);
        let d = dmr_bs_slc(1, &[], &s2, &[sys_parms_slc(false, SYS, 100)]);
        every(TRUNK_PERIOD, 3.3, TRUNK_PERIOD, |_| Track::fm(rate, fsk4(&d, 4800.0, DEV_DMR, rate)))
    });
    [tscc, payload]
}

/// The demo's Capacity Plus site, colour code 1: LCN 1 on 455.0125 MHz and LCN 2 on 455.0375 MHz
/// (the channel table the app fills in for the demo). The rest channel, LCN 1 slot 1, sends site
/// status; from 5 s to 11 s it lists TG 11 on LSN 3 (LCN 2 slot 1), which carries the call.
fn capplus_site() -> [Emitter; 2] {
    use sdr_ch_dmr::synth::*;
    let rest = emitter(455.0125e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let pairs = (TRUNK_PERIOD / 0.06).round() as usize;
        let s1: Vec<Vec<bool>> = (0..pairs)
            .map(|k| {
                let busy = (5.0..11.0).contains(&(k as f64 * 0.06));
                dmr_csbk(1, &capplus_status(1, if busy { &[(3, 11)] } else { &[] }))
            })
            .collect();
        let d = dmr_bs_slc(1, &s1, &[], &[capplus_rest_slc(1, 1)]);
        looped(Track::fm(rate, fsk4(&d, 4800.0, DEV_DMR, rate)))
    });
    let lcn2 = emitter(455.0375e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let call = DmrCall {
            cc: 1,
            src: 4_711,
            dst: 11,
            group: true,
            encrypted: false,
            alias: None,
            gps: None,
            superframes: 15,
        };
        let d = dmr_bs_slc(1, &dmr_voice(&call, 22), &[], &[capplus_rest_slc(1, 1)]);
        every(TRUNK_PERIOD, 5.1, TRUNK_PERIOD, |_| Track::fm(rate, fsk4(&d, 4800.0, DEV_DMR, rate)))
    });
    [rest, lcn2]
}

/// A P25 site (WACN BEE00, system 3A1, RFSS 1 site 4, NAC 293): the control channel on
/// 851.03125 MHz (channel 1-2) sends IDEN_UP (Phase 1), IDEN_UP_TDMA (Phase 2), NET_STS_BCST and
/// RFSS_STS_BCST. From 4 s to 10 s it grants a Phase 1 call (TG 1001, channel 1-10, 851.13125 MHz);
/// from 11 s to 16 s it grants a Phase 2 TDMA call (TG 2002, channel 3-17 = carrier 8 slot 2,
/// 851.1 MHz), sent as a real Phase 2 carrier (H-DQPSK 6000 Bd, scrambled with the site's seed).
fn p25_site() -> [Emitter; 3] {
    use sdr_ch_dmr::synth::*;
    const NAC: u16 = 0x293;
    let control = emitter(851.03125e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let iden = (0x3D, [0x13, 0x22, 0xD0, 0x64, 0x0A, 0x25, 0x10, 0xA2]);
        // IDEN_UP_TDMA id 3: channel type 3 (2-slot), base 851.0 MHz, spacing 12.5 kHz, no offset.
        let iden_t = (0x33, [0x33, 0x80, 0x00, 0x64, 0x0A, 0x25, 0x0B, 0xC0]);
        let net = (0x3B, [0x01, 0xBE, 0xE0, 0x03, 0xA1, 0x10, 0x02, 0x70]);
        let rfss = (0x3A, [0x01, 0x13, 0xA1, 0x01, 0x04, 0x10, 0x02, 0x70]);
        let grant = (0x00, [0x00, 0x10, 0x0A, 0x03, 0xE9, 0x12, 0xD6, 0x87]);
        let update = (0x02, [0x10, 0x0A, 0x03, 0xE9, 0x10, 0x0A, 0x03, 0xE9]);
        // GRP_V_CH_GRANT TG 2002 on channel 3-17 (Phase 2 TDMA, slot 2).
        let grant2 = (0x00, [0x00, 0x30, 0x11, 0x07, 0xD2, 0x12, 0xD6, 0x87]);
        let tsdus = (TRUNK_PERIOD / 0.075).round() as usize;
        let msgs: Vec<(u8, [u8; 8])> = (0..tsdus)
            .flat_map(|k| {
                let t = k as f64 * 0.075;
                if (4.0..10.0).contains(&t) {
                    [grant, update, iden_t]
                } else if (11.0..16.0).contains(&t) {
                    [grant2, iden_t, iden]
                } else if k % 2 == 0 {
                    [iden, net, rfss]
                } else {
                    [iden_t, net, rfss]
                }
            })
            .collect();
        looped(Track::fm(rate, fsk4(&p25_control(NAC, &msgs), 4800.0, DEV_P25, rate)))
    });
    let voice = emitter(851.13125e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let call = P25Call {
            nac: NAC,
            src: 1_234_567,
            dst: 1001,
            group: true,
            algid: 0x80,
            kid: 0,
            emergency: false,
            superframes: 14,
        };
        every(TRUNK_PERIOD, 4.3, TRUNK_PERIOD, |_| Track::fm(rate, fsk4(&p25_voice(&call, 23), 4800.0, DEV_P25, rate)))
    });
    // Phase 2 traffic on 851.1 MHz (68.75 kHz from the control channel, inside the view).
    let voice2 = emitter(851.1e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let call = P25Call {
            nac: NAC,
            src: 1_234_567,
            dst: 2002,
            group: true,
            algid: 0x80,
            kid: 0,
            emergency: false,
            superframes: 11,
        };
        let d = p25p2_voice(0xBEE00, 0x3A1, [None, Some(&call)], 47);
        every(TRUNK_PERIOD, 11.0, TRUNK_PERIOD, |_| Track::fm(rate, fsk4(&d, 6000.0, DEV_P25P2, rate)))
    });
    [control, voice, voice2]
}

/// dPMR446 on 446.103125 MHz (channel 1): a short all-call every 20 s.
fn dpmr446() -> Emitter {
    use sdr_ch_dmr::synth::*;
    emitter(446.103125e6, 4e3, 0.08, || {
        let rate = 48_000.0;
        let call = DpmrCall {
            cc: 5,
            called: 0x00_FFFF,
            own: 4_711,
            all_call: true,
            superframes: 8,
        };
        every(20.0, 6.0, 20.0, |_| {
            Track::fm(rate, fsk4(&dpmr_voice(&call, 3), 2400.0, DEV_DPMR, rate))
        })
    })
}

/// P25 on 769.24375 MHz (the US 700 MHz interoperability calling channel, NAC F7E): every 24 s a
/// talkgroup call, then an AES-encrypted unit-to-unit call.
fn p25_conventional() -> Emitter {
    use sdr_ch_dmr::synth::*;
    emitter(769.24375e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        every(24.0, 1.0, 12.0, |k| {
            let call = P25Call {
                nac: 0xF7E,
                src: 1_234_567,
                dst: if k == 0 { 1 } else { 7_654_321 },
                group: k == 0,
                algid: if k == 0 { 0x80 } else { 0x84 },
                kid: 0x0101,
                emergency: false,
                superframes: if k == 0 { 8 } else { 4 },
            };
            Track::fm(rate, fsk4(&p25_voice(&call, 11), 4800.0, DEV_P25, rate))
        })
    })
}

/// A System Fusion repeater on 439.350 MHz: OZ9TST calls ALL every 20 s, sending its GPS position.
fn ysf_repeater() -> Emitter {
    use sdr_ch_dmr::synth::*;
    emitter(439.35e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let call = YsfCall {
            src: "OZ9TST".into(),
            dst: "ALL".into(),
            down: "OZ0RPT".into(),
            up: "OZ0RPT".into(),
            mode: VD2,
            frames: 25,
            dt: ysf_gps(55.705, 12.55),
        };
        every(20.0, 1.0, 20.0, |_| {
            Track::fm(rate, fsk4(&ysf_voice(&call, 12), 4800.0, DEV_YSF, rate))
        })
    })
}

/// A D-STAR repeater on 145.6625 MHz: a CQ with a slow-data message and D-PRS position every 20 s.
fn dstar_repeater() -> Emitter {
    use sdr_ch_dmr::synth::*;
    emitter(145.6625e6, 4e3, 0.08, || {
        let rate = 48_000.0;
        let call = DstarCall {
            my: "OZ9TST".into(),
            suffix: "ID51".into(),
            ur: "CQCQCQ".into(),
            rpt1: "OZ0DS  B".into(),
            rpt2: "OZ0DS  G".into(),
            message: Some("RustSDR D-Star demo".into()),
            dprs: Some((55.6761, 12.5683)),
            superframes: 7,
        };
        every(20.0, 1.0, 20.0, |_| {
            Track::fm(rate, gmsk(&dstar_voice(&call, 13), 4800.0, DEV_DSTAR, rate))
        })
    })
}

/// An M17 station on 433.700 MHz: every 20 s a Codec 2 voice stream (sung vowels) with a text, then
/// a text message.
fn m17_station() -> Emitter {
    use sdr_ch_dmr::synth::*;
    emitter(433.7e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let call = M17Call {
            src: "OZ9TST".into(),
            dst: "@ALL".into(),
            can: 0,
            encrypted: false,
            text: Some("RustSDR M17 demo".into()),
            gps: None,
            frames: 75,
        };
        every(20.0, 1.0, 6.0, |k| {
            let d = if k == 0 {
                m17_voice(&call, 14)
            } else {
                m17_sms("OZ9TST", "OZ1RST", 0, "Hej fra RustSDR via M17")
            };
            Track::fm(rate, fsk4(&d, 4800.0, DEV_M17, rate))
        })
    })
}

/// POCSAG 1200 on 439.9875 MHz (DAPNET): an alpha page and a numeric page every 10 s; the third
/// burst is a FLEX 1600/2 frame instead and the fourth a GSC 600 batch.
fn pager() -> Emitter {
    use sdr_ch_pager::synth::{flex_frame, flex_preamble, message, transmission};
    emitter(439.9875e6, 6e3, 0.08, || {
        let rate = 48_000.0;
        let pages = [
            [
                (
                    2_000_123,
                    message(
                        2_000_123,
                        3,
                        "RustSDR demo: welcome to POCSAG paging!",
                        false,
                    ),
                ),
                (1_234_567, message(1_234_567, 0, "0123 456 789", true)),
            ],
            [
                (
                    80_808,
                    message(
                        80_808,
                        3,
                        "DAPNET: weather Copenhagen 12C, wind SW 5 m/s",
                        false,
                    ),
                ),
                (4_711, message(4_711, 0, "112", true)),
            ],
        ];
        every(40.0, 4.0, 10.0, |k| {
            if k == 3 {
                let bits = sdr_ch_pager::gsc::synth::transmission(
                    &[(1_234_565, Some((false, "RUSTSDR DEMO: GSC PAGING"))), (1_234_669, None)],
                    false,
                );
                return Track::fm(rate, nrz(&bits, 600.0, rate, 4_500.0));
            }
            if k == 2 {
                let pages = [
                    (
                        0,
                        1_100_001,
                        "alpha",
                        "RustSDR demo: this page came over FLEX",
                    ),
                    (0, 345_678, "numeric", "5551234"),
                ];
                let mut sym = flex_preamble();
                sym.extend(flex_frame(1600, 2, 0, 0, &pages, &|_| 0));
                let freq = sym
                    .iter()
                    .flat_map(|&(l, baud)| {
                        std::iter::repeat_n(l * 4_800.0, (rate / baud as f64) as usize)
                    })
                    .collect();
                return Track::fm(rate, freq);
            }
            // POCSAG: a 1 is the lower frequency.
            let bits: Vec<bool> = transmission(&pages[k % 2], &|_| 0)
                .iter()
                .map(|b| !b)
                .collect();
            Track::fm(rate, nrz(&bits, 1200.0, rate, 4_500.0))
        })
    })
}

/// PMR446 channel 1 between its voice bursts (3–7 s of each 12 s): a DTMF string, then a ZVEI1
/// and a CCIR selective call.
fn tone_calls() -> Emitter {
    use sdr_ch_tones::synth;
    emitter(446.00625e6, 6e3, 0.08, || {
        let rate = 16_000.0;
        let fm = |a: Vec<f32>| Track::fm(rate, a.iter().map(|s| 2.5e3 * s).collect());
        let call = |std, code| fm(synth::selcall(std, code, rate).expect("selcall"));
        (
            12.0,
            vec![
                (7.5, fm(synth::dtmf("4711#", rate))),
                (9.6, call("ZVEI1", "12345")),
                (10.5, call("CCIR", "90210")),
            ],
        )
    })
}

/// An end-of-train device on 457.9375 MHz reporting every 6 s: brake pressure falling as the
/// train brakes, then standing.
fn end_of_train() -> Emitter {
    use sdr_ch_tones::eot;
    emitter(457.9375e6, 6e3, 0.08, || {
        let rate = 16_000.0;
        let burst = |psi, motion| {
            let bits = eot::burst(&eot::packet(41_273, psi, motion, true));
            Track::fm(rate, sdr_dsp::ffsk::modulate(bits, rate).iter().map(|a| 3e3 * a).collect())
        };
        (24.0, vec![(1.0, burst(90, true)), (7.0, burst(78, true)), (13.0, burst(64, false)), (19.0, burst(64, false))])
    })
}

/// NAVTEX on 518 kHz from a made-up Danish-coast station "D": a navigational warning and a
/// forecast, one every 45 s (SITOR-B, 100 Bd, ±85 Hz).
fn navtex() -> Emitter {
    use sdr_ch_fsk::synth::{fsk, navtex_message, sitor_b, sitor_bits};
    emitter(518e3, 200.0, 0.02, || {
        let msgs = [
            navtex_message(
                'D',
                'A',
                7,
                "DEMO COAST RADIO NAVWARN 07/26\nOERESUND, NORTHERN PART.\nBUOY 55-58.2N 012-38.4E OFF STATION.\nMARINERS ADVISED TO NAVIGATE WITH CAUTION.",
            ),
            navtex_message(
                'D',
                'E',
                15,
                "DEMO COAST RADIO WEATHER 121200 UTC\nKATTEGAT, OERESUND: SW 8-13 M/S, LATER W. RAIN. VIS GOOD.",
            ),
        ];
        let rate = 2_000.0;
        every(90.0, 1.0, 45.0, |k| {
            let bits = sitor_bits(&sitor_b(&msgs[k % 2], 20));
            Track::fm(rate, fsk(&bits, 100.0, 170.0, rate))
        })
    })
}

/// VHF DSC on channel 70 (156.525 MHz): a routine call proposing channel 72, then a distress
/// alert with a position in the Øresund, every 20 s.
fn dsc_calls() -> Emitter {
    use sdr_ch_fsk::synth::{distress, dsc_bits, dsc_vhf_audio, individual};
    emitter(156.525e6, 6e3, 0.08, || {
        let rate = 24_000.0;
        let calls = [
            individual(219_876_540, 219_123_450, 100, 100, 72),
            distress(219_555_120, 107, 55.75, 12.75, 1200),
        ];
        every(20.0, 2.0, 9.0, |k| {
            let audio = dsc_vhf_audio(&dsc_bits(&calls[k % 2], 20), rate);
            Track::fm(rate, audio.iter().map(|a| a * 3_000.0).collect())
        })
    })
}

/// RTTY on 20 m: a CQ at 45.45 Bd, 170 Hz shift, 1.6 kHz above the 14.080 MHz dial (USB).
fn rtty() -> Emitter {
    emitter(14.0816e6, 200.0, 0.01, || {
        let rate = 1_000.0;
        let t = Track::fm(
            rate,
            sdr_ch_fsk::synth::rtty(
                "RYRYRYRY CQ CQ CQ DE OZ1RST OZ1RST PSE K\n",
                45.45,
                170.0,
                false,
                rate,
            ),
        );
        (t.duration() + 4.0, vec![(0.0, t)])
    })
}

/// A second RTTY station on 20 m, 3.5 kHz above the 14.080 MHz dial, for the skimmer.
fn rtty_contest() -> Emitter {
    emitter(14.0835e6, 200.0, 0.01, || {
        let rate = 1_000.0;
        let t = Track::fm(rate, sdr_ch_fsk::synth::rtty("RYRYRY CQ TEST DE W1AW W1AW TEST\n", 45.45, 170.0, false, rate));
        (t.duration() + 3.0, vec![(0.0, t)])
    })
}

/// PSK on 20 m, 1.0 and 1.6 kHz above the 14.070 MHz dial (USB).
fn psk(hz: f64, baud: f64, text: &'static str) -> Emitter {
    emitter(hz, 150.0, 0.01, move || {
        let rate = 2_000.0;
        let t = Track::am(rate, sdr_ch_psk::synth::bpsk(text, baud, rate));
        (t.duration() + 3.0, vec![(0.0, t)])
    })
}

/// PSK125R (robust PSK, as PSKmail uses) on 20 m, 0.5 kHz above the 14.070 MHz dial (USB).
fn pskr() -> Emitter {
    emitter(14.0705e6, 250.0, 0.01, || {
        let rate = 2_000.0;
        let t = Track::am(rate, sdr_ch_psk::synth::pskr("PSKR test de OZ2PSR OZ2PSR k\n", 125.0, rate));
        (t.duration() + 3.0, vec![(0.0, t)])
    })
}

/// Shanwick calling an aircraft by SELCAL on 8.891 MHz (USB): code JM-AS every 20 s. Each tone
/// pair as one carrier halfway between the tones, its amplitude beating at their difference.
fn selcal_call() -> Emitter {
    emitter(8.891e6, 1_600.0, 0.02, || {
        let rate = 8_000.0;
        let [p, q] = sdr_ch_tones::selcal::tones("JM-AS").expect("a valid SELCAL code");
        let (mut freq, mut amp) = (Vec::new(), Vec::new());
        for (secs, (a, b)) in [(1.0, p), (0.2, (0.0, 0.0)), (1.0, q)] {
            let n = (secs * rate) as usize;
            freq.extend(vec![((a + b) / 2.0) as f32; n]);
            amp.extend((0..n).map(|i| if a > 0.0 { (PI * (b - a) * i as f64 / rate).cos() as f32 } else { 0.0 }));
        }
        (20.0, vec![(3.0, Track { rate, freq, amp })])
    })
}

/// A NOAA Weather Radio alert on 162.550 MHz (WX1): a Required Weekly Test SAME header sent three
/// times then the end-of-message, as NWR broadcasts it. The other NWR channels get a copy in
/// [`everywhere`].
fn weather_alert() -> Emitter {
    emitter(162.55e6, 8_000.0, 0.08, || {
        let rate = 24_000.0;
        let freq = sdr_ch_same::synth::alert_fm("ZCZC-WXR-RWT-039173+0015-1421737-KCLE/NWS-", rate);
        (20.0, vec![(2.0, Track::fm(rate, freq))])
    })
}

/// The Buzzer (UVB-76) on 4625 kHz: a harsh ~810 Hz tone that buzzes on and off around the clock,
/// for the shortwave-utility radio preset. Upper sideband, so the carrier sits a tone above the dial.
fn the_buzzer() -> Emitter {
    emitter(4.625e6 + 810.0, 1_500.0, 0.06, || {
        let rate = 8_000.0;
        // ~0.7 s on, ~0.5 s off, with short ramps so there is no click.
        let (on, off, ramp) = ((0.7 * rate) as usize, (0.5 * rate) as usize, (0.01 * rate) as usize);
        let amp: Vec<f32> = (0..on + off)
            .map(|i| if i < on { (i.min(on - i).min(ramp) as f32 / ramp as f32).min(1.0) } else { 0.0 })
            .collect();
        looped(Track::am(rate, amp))
    })
}

/// The TDF time signal on 162 kHz (phase-modulated, central European time): two minutes, 12:00
/// and 12:01 on a fixed demo day, looped.
fn time_signal() -> Emitter {
    use sdr_ch_timesig::{code, synth};
    emitter(162e3, 20.0, 0.05, || {
        let rate = 1_000.0;
        let first = code::days_from_civil(2030, 6, 21) * 1440 + 12 * 60;
        let (_, freq) = synth::modulation(code::Station::Tdf, first, 2, true, rate);
        looped(Track::fm(rate, freq))
    })
}

/// Meshtastic LongFast (SF11, 250 kHz) on 869.525 MHz: node info, position and a text message.
fn lora() -> Emitter {
    emitter(869.525e6, 130e3, 0.03, || {
        let from = 0x52AB_1234;
        let mut user = mesh::pb_bytes(1, b"!52ab1234");
        user.extend(mesh::pb_bytes(2, b"RustSDR demo"));
        user.extend(mesh::pb_bytes(3, b"RSDR"));
        let mut pos = mesh::pb_fixed32(1, (55.6761 * 1e7) as i32 as u32);
        pos.extend(mesh::pb_fixed32(2, (12.5683 * 1e7) as i32 as u32));
        pos.extend(mesh::pb_int(3, 15));
        let packets = [
            mesh::packet(from, 1001, 4, &user),
            mesh::packet(from, 1002, 3, &pos),
            mesh::packet(from, 1003, 1, b"Hello mesh from the RustSDR demo radio!"),
        ];
        let tx = Tx {
            sf: 11,
            cr: 1,
            bw: 250e3,
            sync_word: sdr_ch_lora::SYNC_MESHTASTIC,
            preamble: 16,
            crc: true,
        };
        let rate = 500e3;
        every(30.0, 3.0, 10.0, |k| {
            Track::fm(
                rate,
                iq_to_freq(&tx.iq(&packets[k % 3], rate, 0.0, 0.0, 0.0, 300.0, 1), rate),
            )
        })
    })
}

/// Something for the analyser to puzzle over: a 2-FSK burst at 315 MHz no decoder knows.
fn unknown_fsk() -> Emitter {
    emitter(315.0e6, 30e3, 0.08, || {
        let mut r = Rng(77);
        let bits: Vec<bool> = (0..32)
            .map(|i| i % 2 == 0)
            .chain((0..96).map(|_| r.f() < 0.5))
            .collect();
        let rate = 100e3;
        let one: Vec<f32> = nrz(&bits, 4_800.0, rate, 19e3);
        let gap = vec![0.0; (0.01 * rate) as usize];
        let mut freq = Vec::new();
        let mut amp = Vec::new();
        for _ in 0..3 {
            amp.extend(std::iter::repeat_n(1.0, one.len()).chain(gap.iter().copied()));
            freq.extend(one.iter().copied().chain(gap.iter().copied()));
        }
        (9.0, vec![(2.0, Track { rate, freq, amp })])
    })
}

/// A NOAA APT weather-satellite picture on 137.100 MHz: 120 lines (60 s) of clouds over land
/// and sea, visible channel A and infrared channel B, looping.
fn noaa_apt() -> Emitter {
    use sdr_ch_wxsat::apt_synth::{freq, line_words};
    emitter(137.1e6, 25e3, 0.08, || {
        let px = |x: f64, y: f64, ir: bool| {
            let land =
                ((x * 0.004 + y * 0.03).sin() + (x * 0.011 - y * 0.02).cos() > 0.6) as u8 as f64;
            let cloud = ((x * 0.021 + y * 0.13).sin() * (x * 0.007 - y * 0.05).cos()
                + (x * 0.043 + y * 0.071).sin() * 0.5)
                .max(0.0);
            let v = if ir {
                0.25 + 0.1 * land + 0.6 * cloud
            } else {
                0.1 + 0.25 * land + 0.7 * cloud
            };
            (v.min(1.0) * 255.0) as u8
        };
        let words: Vec<u8> = (0..120)
            .flat_map(|y| {
                let row = |ir| {
                    (0..909)
                        .map(|x| px(x as f64, y as f64, ir))
                        .collect::<Vec<u8>>()
                };
                line_words(&row(false), &row(true))
            })
            .collect();
        let rate = 20_800.0;
        looped(Track::fm(rate, freq(&words, rate)))
    })
}

/// Amateur TV on 1255 MHz: an FM test card with "RUSTSDR" in its name box, 625/50 black and
/// white. One frame (40 ms at 4 MS/s, 0.6 MB) loops, so the picture is real full-rate video that
/// costs the same per sample as any other signal; the demo's 2.4 MS/s shows it 125 pixels wide
/// (colour would need ~11 MS/s).
fn amateur_tv() -> Emitter {
    use sdr_ch_atv::{Standard, synth};
    emitter(1255e6, 1.1e6, 0.3, || {
        let rate = 4e6;
        let card = synth::Image::pattern(synth::Pattern::Card("RUSTSDR"), 320, 240);
        let video = synth::composite(&card, Standard::S625, false, rate, 0.04);
        // ±600 kHz keeps the carrier inside the 2.048 and 2.4 MS/s spans.
        looped(Track::fm(
            rate,
            video.iter().map(|v| (2.0 * v - 1.0) * 600e3).collect(),
        ))
    })
}

/// Analog FPV video on Raceband 1 (5658 MHz), for the FPV band scan and the drone-links monitor:
/// the amateur-TV test card again, ±600 kHz so the demo's span holds it.
fn fpv_video() -> Emitter {
    use sdr_ch_atv::{Standard, synth};
    emitter(5658e6, 1.1e6, 0.3, || {
        let rate = 4e6;
        let card = synth::Image::pattern(synth::Pattern::Card("FPV R1"), 320, 240);
        let video = synth::composite(&card, Standard::S625, false, rate, 0.04);
        looped(Track::fm(rate, video.iter().map(|v| (2.0 * v - 1.0) * 600e3).collect()))
    })
}

/// An ELRS-900-like LoRa control link on 867.5 MHz: SF7 at 500 kHz, a 10-byte packet every 20 ms
/// (50 Hz). Fixed frequency (the real thing hops).
fn lora_control_link() -> Emitter {
    emitter(867.5e6, 260e3, 0.05, || {
        let tx = Tx { sf: 7, cr: 1, bw: 500e3, sync_word: 0x12, preamble: 8, crc: true };
        let rate = 1e6;
        let iq = tx.iq(b"RC 1500 15", rate, 0.0, 0.0, 0.0, 300.0, 1);
        (0.02, vec![(0.0, Track::fm(rate, iq_to_freq(&iq, rate)))])
    })
}

/// An FHSS control link near 2.44 GHz (FrSky/ELRS-like): 1 ms 2-FSK bursts (100 kbit/s, ±25 kHz)
/// every 2 ms, hopping over 16 channels 0.5 MHz apart (2.436–2.4435 GHz) in a fixed shuffled order.
/// One emitter per channel, so a hop never aliases into a span it is not in.
fn fhss_control_link() -> Vec<Emitter> {
    const ORDER: [usize; 16] = [0, 7, 13, 4, 10, 1, 15, 6, 11, 3, 9, 14, 2, 8, 12, 5];
    (0..16)
        .map(|ch| {
            let slot = ORDER.iter().position(|&c| c == ch).unwrap_or(0);
            emitter(2.436e9 + ch as f64 * 0.5e6, 60e3, 0.05, move || {
                let mut r = Rng(ch as u64 + 101);
                let bits: Vec<bool> = (0..100).map(|_| r.f() < 0.5).collect();
                (0.032, vec![(slot as f64 * 0.002, Track::fm(1e6, nrz(&bits, 100e3, 1e6, 25e3)))])
            })
        })
        .collect()
}

/// Digital TV: a DVB-T multiplex on UHF channel 30 (546 MHz: 2K, guard 1/8, 16-QAM 2/3, cell
/// 0x2A01, two services) and a DVB-T2 one on channel 38 (610 MHz: P1 preambles and 32K symbols);
/// also a plain OFDM block on 5.8 GHz (a drone video link stand-in).
/// One super-frame (69 ms) or T2 frame (54 ms) loops. The demo mixes amplitude tracks without
/// filtering, so each 7.6 MHz multiplex is cut into sixteen 0.57 MHz sub-bands, each an I and a Q
/// emitter a quarter turn apart, mixed in when their centre is in the span; they add back up to
/// the multiplex, with at most a quarter of a sub-band folded in at the span edges.
fn digital_tv(v: &mut Vec<Emitter>) {
    use sdr_ch_dvbt::ofdm::{CodeRate, Constellation, Guard, Mode};
    use sdr_ch_dvbt::{p1, synth};
    use std::sync::{Arc, OnceLock};
    let rate = 64e6 / 7.0;
    let dvbt = || {
        let p = synth::Params {
            mode: Mode::K2,
            guard: Guard(2),
            constellation: Constellation::Qam16,
            rate: CodeRate::R23,
            cell_id: Some(0x2A01),
        };
        let mut tx = synth::Tx::new(p);
        let mut i = 0;
        let mut next = || {
            i += 1;
            synth::test_packet(i - 1)
        };
        (0..4 * 68).flat_map(|_| tx.symbol(&mut next)).collect::<Vec<_>>()
    };
    let dvbt2 = || {
        let mut x = p1::symbol();
        x.extend(synth::ofdm_filler(32768, 27265, 256, 15, 0x7D2));
        x
    };
    type Make = fn() -> Vec<Complex32>;
    type Bands = Arc<OnceLock<Vec<(f64, Vec<Complex32>)>>>;
    // An OFDM video/data link stand-in at 5.8 GHz for the drone-links monitor: 1K carriers, guard
    // 1/4 (112 µs useful symbol), 7.6 MHz wide.
    let link = || synth::ofdm_filler(1024, 853, 256, 16, 0x5800);
    let muxes: [(f64, Make); 3] = [(546e6, dvbt), (610e6, dvbt2), (5800e6, link)];
    const BANDS: usize = 16;
    for (hz, make) in muxes {
        let cache: Bands = Arc::default();
        for s in 0..BANDS {
            // The sub-band centres of `synth::slices` (both periods divide by 2 × 16).
            let off = rate * ((2 * s + 1) as f64 / (2 * BANDS) as f64 - 0.5);
            for q in [false, true] {
                let cache = cache.clone();
                let mut e = emitter(hz + off, 1.0, 0.12, move || {
                    let (o, y) = &cache.get_or_init(|| synth::slices(&make(), rate, BANDS, 4))[s];
                    debug_assert!((o - off).abs() < 1e-3);
                    let amp = y.iter().map(|c| if q { c.im } else { c.re }).collect();
                    looped(Track::am(rate / 4.0, amp))
                });
                if q {
                    e.phase = 1 << 30;
                }
                v.push(e);
            }
        }
    }
}

/// Pulse trains (µs, mark first) as a track at 200 kS/s. FSK: marks +dev, gaps −dev after a 1 ms
/// lead-in; each frame's last gap is silence.
fn pulses(frames: &[Vec<u32>], fsk: bool) -> Track {
    let rate = 200e3;
    let dev = 25e3;
    let (mut freq, mut amp) = (Vec::new(), Vec::new());
    let mut push = |us: f64, a: f32, f: f32| {
        let n = (us * rate / 1e6).round() as usize;
        amp.extend(std::iter::repeat_n(a, n));
        freq.extend(std::iter::repeat_n(f, n));
    };
    for f in frames {
        if fsk {
            push(1000.0, 1.0, -dev);
        }
        for (k, &d) in f.iter().enumerate() {
            let last = k + 1 == f.len();
            match (k % 2 == 0, fsk && !last) {
                (true, _) => push(d as f64, 1.0, dev),
                (false, true) => push(d as f64, 1.0, -dev),
                (false, false) => push(d as f64, 0.0, 0.0),
            }
        }
    }
    if !fsk {
        freq.clear();
    }
    Track { rate, freq, amp }
}

/// 433.92 / 868.3 MHz devices: a weather sensor, a pool thermometer, a remote switch, a doorbell,
/// a car-alarm remote, a blind motor (FSK) and a passing car's tyre sensor (FSK, first at 19 s), each sending its frame
/// three times.
fn ism_devices(v: &mut Vec<Emitter>) {
    // (Hz, period s, first burst s, FSK?, frame)
    type Device = (f64, f64, f64, bool, fn() -> Vec<u32>);
    let list: Vec<Device> = vec![
        (433.93e6, 30.0, 2.0, false, || {
            ism::alecto_frame(0x42, 215, 61)
        }),
        (433.91e6, 45.0, 12.0, false, || {
            ism::conrad_frame(0x0033, 281)
        }),
        (433.92e6, 20.0, 7.0, false, || {
            ism::newkaku_frame(0x12_3456, false, true, 5, None, 275)
        }),
        (433.94e6, 25.0, 17.0, false, || {
            ism::chip(&ism::bits_of(0xA5C3E7, 24), 320)
        }),
        // A counter-based car-alarm remote: named only.
        (433.90e6, 30.0, 4.0, false, || {
            ism::counter_alarm(&ism::bits_of(0x12_3456_789A, 41), 400)
        }),
        (868.3e6, 15.0, 5.0, true, || {
            ism::dooya_frame(0xA1B2_C3D4, 1, 2)
        }),
        (433.92e6, 60.0, 19.0, true, || {
            sdr_ch_ism::tpms::synth::citroen_frame(0x0D3E_7A51, 230.5, 21)
        }),
    ];
    for (hz, period, first, fsk, frame) in list {
        v.push(emitter(hz, 30e3, 0.1, move || {
            let f = frame();
            (
                period,
                vec![(first, pulses(&[f.clone(), f.clone(), f], fsk))],
            )
        }));
    }
}

/// A Z-Wave network on 868.40 MHz (a switch and its energy meter reporting at 40 kbit/s, a sensor's
/// temperature, and its battery report at 9.6 kbit/s on 868.42 MHz, an S0-secured lock command), a newer node at 100 kbit/s on 869.85 MHz, and two meters on
/// 868.95 MHz (a water meter in T1, an encrypted heat meter in C1), every 10 / 12 s; a gas meter
/// in wM-Bus mode N on 169.40625 MHz and a water meter on its 4-GFSK channel g (169.4375 MHz), a Wi-SUN meter on 866.3 MHz, a MAX! radiator thermostat and
/// a Homematic weather sensor on 868.3 MHz, and a Badger ORION Endpoint water meter on 904.56 MHz.
fn smart_home() -> [Emitter; 8] {
    let rate = 400e3;
    [
        emitter(868.4e6, 60e3, 0.1, move || {
            let home = 0xE7A1_2C04;
            let r2 = |src, dst, seq, p: &[u8]| zwave::synth::singlecast(home, src, dst, seq, p, zwave::Rate::R2);
            let switch = r2(5, 1, 3, &[0x25, 0x03, 0xFF]);
            let battery = zwave::synth::singlecast(home, 9, 1, 7, &[0x80, 0x03, 82], zwave::Rate::R1);
            // The sensor's temperature (21.5 °C) and the plug's energy meter (1234.56 kWh, 60 s ago 1231.00).
            let temp = r2(9, 1, 8, &[0x31, 0x05, 0x01, 0x22, 0x00, 0xD7]);
            let meter = r2(5, 1, 4, &[0x32, 0x02, 0x21, 0x44, 0x00, 0x01, 0xE2, 0x40, 0x00, 0x3C, 0x00, 0x01, 0xE0, 0xDC]);
            // A lock (node 2) hands the controller a nonce, then the controller sends it an S0-encrypted
            // command (network key 000102…0F, the spec's test vector).
            let nonce = r2(2, 1, 1, &[0x98, 0x80, 0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6, 0x07, 0x18]);
            let secured = r2(1, 2, 2, &[
                0x98, 0x81, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x2F, 0x67, 0xB8, 0xF9, 0xA1, 0xBD, 0x43, 0x76, 0x83, 0x3F, 0xDF, 0x9F, 0x6C,
            ]);
            let track = |f: &[u8], r| Track::fm(rate, zwave::synth::freq(f, r, rate));
            (
                10.0,
                vec![
                    (1.0, track(&switch, zwave::Rate::R2)),
                    (3.0, track(&temp, zwave::Rate::R2)),
                    (5.0, track(&battery, zwave::Rate::R1)),
                    (7.0, track(&meter, zwave::Rate::R2)),
                    (8.0, track(&nonce, zwave::Rate::R2)),
                    (8.3, track(&secured, zwave::Rate::R2)),
                ],
            )
        }),
        emitter(869.85e6, 60e3, 0.1, move || {
            // Node 12 reports its switch on, at R3.
            let on = zwave::synth::singlecast(0xE7A1_2C04, 12, 1, 1, &[0x25, 0x03, 0xFF], zwave::Rate::R3);
            (10.0, vec![(2.0, Track::fm(rate, zwave::synth::freq(&on, zwave::Rate::R3, rate)))])
        }),
        emitter(868.95e6, 100e3, 0.1, move || {
            // Volume 1234.567 m³ (8-digit BCD, litres) and flow temperature 11.5 °C.
            let water = wmbus::synth::frame("DEM", 31_415_926, 0x40, 0x07, 0, &[0x0C, 0x13, 0x67, 0x45, 0x23, 0x01, 0x02, 0x5A, 0x73, 0x00]);
            // The heat meter's data (energy 4.567 MWh, volume 1234.56 m³, flow 55.3 °C, return
            // 31.2 °C) is encrypted in security mode 5. To try decryption, enter this demo
            // transmitter's key for "DEM 27182818": 52757374 53445220 64656D6F 206B6579.
            let heat_records = [0x04, 0x06, 0xD7, 0x11, 0, 0, 0x04, 0x14, 0x40, 0xE2, 0x01, 0, 0x02, 0x5A, 0x29, 0x02, 0x02, 0x5E, 0x38, 0x01];
            let heat = wmbus::synth::frame_mode5("DEM", 27_182_818, 0x12, 0x04, b"RustSDR demo key", &heat_records);
            let track = |c: &[bool]| Track::fm(rate, wmbus::synth::freq(c, false, rate));
            (12.0, vec![(3.0, track(&wmbus::synth::t_chips(&water))), (8.0, track(&wmbus::synth::c_chips(&heat, false)))])
        }),
        emitter(169.40625e6, 10e3, 0.1, move || {
            // A gas meter in mode N (channel a, 4.8 kbit/s GFSK): volume 1234.567 m³.
            let gas = wmbus::synth::frame("DEM", 16_180_339, 0x30, 0x03, 0, &[0x0C, 0x13, 0x67, 0x45, 0x23, 0x01]);
            let f = phy::fsk(&wmbus::synth::f_chips(&gas, false), 4.8e3, rate, 2.4e3, Some(0.5));
            (15.0, vec![(4.0, Track::fm(rate, f))])
        }),
        emitter(169.4375e6, 12e3, 0.1, move || {
            // A water meter in mode N on channel g (19.2 kbit/s 4-GFSK): volume 1234.567 m³.
            let water = wmbus::synth::frame("DEM", 14_142_135, 0x30, 0x07, 0, &[0x0C, 0x13, 0x67, 0x45, 0x23, 0x01]);
            (15.0, vec![(10.0, Track::fm(rate, wmbus::synth::g_freq(&wmbus::synth::f_chips(&water, false), rate)))])
        }),
        emitter(866.3e6, 150e3, 0.1, || {
            // A Wi-SUN meter's PAN advertisement and an encrypted data frame to its parent, at 100 kbit/s.
            let rate = 600e3;
            let (meter, parent) = ([0x02, 0x1A, 0x4E, 0xFF, 0xFE, 0x10, 0x20, 0x30], [0x02, 0x1A, 0x4E, 0xFF, 0xFE, 0x40, 0x50, 0x60]);
            let pa = wisun::synth::wisun(0, 0x5A17, meter, None, false, &[]);
            let data = wisun::synth::wisun(4, 0x5A17, meter, Some(parent), true, &[0xC3; 40]);
            let track = |m: &[u8]| Track::fm(rate, phy::fsk(&wisun::synth::ppdu(m, false, false, true), 100e3, rate, 25e3, Some(1.0)));
            (12.0, vec![(2.0, track(&pa)), (7.0, track(&data))])
        }),
        emitter(868.3e6, 40e3, 0.1, move || {
            // A radiator thermostat (auto, valve 30 %, set 21.0 °C, measured 20.5 °C) and a weather
            // sensor (21.0 °C, 48 %), both to everyone; clear of the blind motor's bursts at 5 s.
            let max = [16, 0x17, 0x04, 0x60, 0x1D, 0x4F, 0x22, 0, 0, 0, 0, 0x00, 30, 42, 0, 205, 0];
            let weather = [12, 0x9A, 0x86, 0x70, 0x2B, 0x5C, 0x71, 0, 0, 0, 0x00, 0xD2, 48];
            let track = |d: &[u8], bidcos| Track::fm(rate, homeauto::synth::cc_freq(d, bidcos, rate));
            (15.0, vec![(1.0, track(&max, false)), (9.0, track(&weather, true))])
        }),
        emitter(904.56e6, 200e3, 0.1, || {
            // The meter hops over 50 channels; this one stays on the lowest. 123 460 gal, 123 200
            // at the day's start, no leak.
            let rate = 2e6;
            let f = orion::synth::frame(41_234_567, [0x0B, 0x41, 0x03], 12_346, 12_320);
            (6.0, vec![(1.0, Track::fm(rate, orion::synth::freq(&f, rate)))])
        }),
    ]
}

/// A drone flying a 300 m circle (2 min per lap, 60 m up) over Copenhagen, sending Remote ID
/// in Bluetooth LE adverts on channel 37 (2.402 GHz) every 0.5 s: a Location every second, and
/// Basic ID, System (operator at the take-off point), Operator ID and Self-ID in turn.
fn drone() -> Emitter {
    drone_on(37)
}

/// The Remote ID drone on advertising channel `ch` (37, 38 or 39: 2402, 2426 or 2480 MHz).
fn drone_on(ch: u8) -> Emitter {
    use sdr_ch_packets::ble::synth as ble;
    use sdr_remoteid::{Location, Message, System, ble_ad, encode};
    let hz = match ch {
        37 => 2402e6,
        38 => 2426e6,
        _ => 2480e6,
    };
    emitter(hz, 1.2e6, 0.1, move || {
        let (rate, period, (lat0, lon0), r) = (4e6, 120.0, (55.6800, 12.5700), 300.0);
        let others = [
            Message::BasicId { id_type: 1, ua_type: 2, id: "1596DEMODRONE01".into() },
            Message::System(System {
                op_location: 0,
                class_type: 1,
                op_lat: Some(lat0 - 0.0021),
                op_lon: Some(lon0 + 0.0013),
                area_count: 1,
                category: 1,
                class: 2,
                ..System::default()
            }),
            Message::OperatorId { id_type: 0, id: "DNKdemo0perator1".into() },
            Message::SelfId { desc_type: 0, text: "RustSDR demo flight".into() },
        ];
        let bursts = (0..(period * 2.0) as usize)
            .map(|k| {
                let t = k as f64 * 0.5;
                let m = if k % 2 == 0 {
                    let a = 360.0 * t / period;
                    let (lat, lon) = travel(lat0, lon0, a, r);
                    Message::Location(Location {
                        status: 2,
                        track_deg: Some((a + 90.0) % 360.0),
                        speed_mps: Some(TAU * r / period),
                        vspeed_mps: Some(0.0),
                        lat: Some(lat),
                        lon: Some(lon),
                        alt_geo_m: Some(75.0),
                        height_m: Some(60.0),
                        h_acc: 10,
                        v_acc: 4,
                        ..Location::default()
                    })
                } else {
                    others[k / 2 % others.len()].clone()
                };
                let ad = ble_ad(k as u8, &encode(2, &m));
                let pdu = ble::adv(2, [0x3C, 0x71, 0xBF, 0x10, 0x20, 0xD0], true, &ad);
                (t + 0.01, Track::fm(rate, ble::freq(&ble::bits(&pdu, ch), rate)))
            })
            .collect();
        (period, bursts)
    })
}

/// A DJI drone (OcuSync 2) sending DroneID on `hz` (2414.5 or 5741.5 MHz): one 9 MHz OFDM burst
/// every 0.2 s at 15.36 MS/s with its position over Copenhagen, the take-off point and the pilot's
/// phone. Only the DroneID card's 15.36 MS/s span shows it whole.
fn dji_drone(hz: f64) -> IqEmitter {
    IqEmitter {
        hz,
        half_bw: 4.5e6,
        level: 0.03,
        build: || {
            use sdr_ch_packets::droneid::{RATE, synth};
            // Padded with silence to 0.2 s: the loop is 25 MB, kept only while in view.
            let mut iq = synth::burst(&synth::record(1));
            iq.resize((0.2 * RATE) as usize, Complex32::default());
            (RATE, iq)
        },
        built: None,
        phase: 0,
    }
}

/// DECT cordless phones: a GAP base on carrier 5 (1888.704 MHz) in an encrypted call (its traffic
/// bearer in slot 2, the handset in slot 14) and an idle GAP base on carrier 4 (1890.432 MHz) with
/// only its dummy bearer in slot 7. A-fields only carry identities, system information and the
/// encryption start; the B-fields are random bits (no voice).
fn dect_bases() -> [Emitter; 2] {
    use sdr_ch_dect::mac::synth::{afield, burst, capabilities, encryption, system};
    use sdr_ch_dect::{BIT_RATE, DEV, FRAME_S, SLOT_S, carrier_hz};
    use sdr_ch_packets::phy::synth::fsk;
    let rate = 4.608e6;
    // (carrier, RFPI, slot, in a call, multiframes per loop)
    let base = move |c: u8, rfpi: u64, slot: u8, call: bool, mfs: usize| {
        emitter(carrier_hz(c), 0.7e6, if call { 0.1 } else { 0.05 }, move || {
            let mut x = rfpi as u32 | 1;
            let mut fill = move || {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x & 1 == 1
            };
            // GAP basic speech, DSC cipher, location registration; full slot, basic A-field set-up.
            let caps = capabilities(1 << 14 | 1 << 8, 1 << 14 | 1 << 10 | 1 << 9);
            let ba = if call { 0b000 } else { 0b111 };
            let mut bursts = Vec::new();
            for f in 0..mfs * 16 {
                let tail = match f % 16 {
                    8 if f / 16 % 2 == 0 => afield(0b100, ba, system(slot, c, 0x3FF)),
                    8 => afield(0b100, ba, caps),
                    3 if call && f < 16 => afield(0b110, ba, encryption(0b0001)),
                    _ => afield(0b011, ba, rfpi),
                };
                let mut tx = vec![(slot, false, tail)];
                if call {
                    let pp = if f == 3 { afield(0b110, ba, encryption(0b0000)) } else { afield(0b011, ba, rfpi) };
                    tx.push((slot + 12, true, pp));
                }
                for (k, pp, a) in tx {
                    let t = f as f64 * FRAME_S + k as f64 * SLOT_S;
                    bursts.push((t, Track::fm(rate, fsk(&burst(pp, a, &mut fill), BIT_RATE, rate, DEV, Some(0.5)))));
                }
            }
            (mfs as f64 * 16.0 * FRAME_S, bursts)
        })
    };
    [base(5, 0x00_1234_5671, 2, true, 4), base(4, 0x00_0BEE_F012, 7, false, 2)]
}

// ---------- Ships and aircraft ----------

const M_PER_DEG: f64 = 111_320.0;

/// Moves (lat, lon) `m` metres along `track_deg`.
fn travel(lat: f64, lon: f64, track_deg: f64, m: f64) -> (f64, f64) {
    let t = track_deg.to_radians();
    (
        lat + m * t.cos() / M_PER_DEG,
        lon + m * t.sin() / (M_PER_DEG * lat.to_radians().cos()),
    )
}

/// Ships in the Øresund on both AIS channels (161.975 / 162.025 MHz): position reports every 6 s
/// per ship and static/voyage data every 30 s, in a 60 s loop.
fn ais_ships() -> Vec<Emitter> {
    // (MMSI, IMO, callsign, name, type, dest, lat, lon, kn, course)
    type Ship = (
        u32,
        u32,
        &'static str,
        &'static str,
        u8,
        &'static str,
        f64,
        f64,
        f64,
        f64,
    );
    const SHIPS: [Ship; 3] = [
        (
            219_012_345,
            9_144_001,
            "OXRS2",
            "OERESUND FERRY",
            60,
            "HELSINGBORG",
            56.037,
            12.64,
            10.0,
            90.0,
        ),
        (
            265_123_456,
            9_354_002,
            "SDRT",
            "NORDIC TRADER",
            70,
            "SZCZECIN",
            55.80,
            12.75,
            12.0,
            180.0,
        ),
        (
            219_876_543,
            9_501_003,
            "OZKB3",
            "KRONBORG",
            80,
            "GOTEBORG",
            55.62,
            12.78,
            9.0,
            10.0,
        ),
    ];
    [(-25e3, 0usize), (25e3, 1)]
        .into_iter()
        .map(|(off, ch)| {
            emitter(162.0e6 + off, 10e3, 0.05, move || {
                let rate = 48_000.0;
                let mut bursts = Vec::new();
                for (s, &(mmsi, imo, call, name, ty, dest, lat, lon, kn, cog)) in
                    SHIPS.iter().enumerate()
                {
                    for k in 0..10 {
                        let t = s as f64 * 2.0 + k as f64 * 6.0 + 0.3;
                        // Alternate channels from one report to the next.
                        if (k + s) % 2 != ch {
                            continue;
                        }
                        let (la, lo) = travel(lat, lon, cog, kn * 0.5144 * t);
                        let msg = if k % 5 == 2 {
                            ais::static_voyage(
                                mmsi,
                                imo,
                                call,
                                name,
                                ty,
                                [80, 20, 10, 10],
                                [6, 15, 18, 0],
                                62,
                                dest,
                            )
                        } else {
                            ais::position(mmsi, la, lo, kn, cog, cog as u16)
                        };
                        let f = ais::gmsk_freq(&ais::on_air_levels(&msg), rate);
                        bursts.push((
                            t,
                            Track::fm(rate, f.into_iter().map(|x| x as f32).collect()),
                        ));
                    }
                }
                (60.0, bursts)
            })
        })
        .collect()
}

/// A Vaisala RS41 radiosonde on 405.100 MHz: one GFSK frame per second, ascending over the Øresund.
/// Each frame carries one calibration fragment (cycling through those that hold coefficients), so
/// the air temperature appears after a few seconds and the humidity after about 20.
/// A DFM-09 and an M10 fly near it on their own frequencies ([`dfm_sonde`], [`m10_sonde`]).
fn sonde() -> Emitter {
    use sdr_ch_sonde::synth as rs;
    emitter(405.1e6, 8e3, 0.06, || {
        let rate = 48_000.0;
        // Reference counts and a linear temperature calibration (co0 + co1 * resistance).
        let (rf1, rf2, co0, co1) = (750.0f32, 1100.0f32, -243.9f32, 0.26f32);
        let (ref1, ref2) = (100_000u32, 900_000u32);
        let frags = rs::cal_subframe(rf1, rf2, co0, co1);
        let (lat, lon) = (55.68, 12.57);
        let order: Vec<usize> = (3..=20).chain(42..=46).collect();
        let mut bursts = Vec::new();
        for k in 0..28u32 {
            let i = order[k as usize % order.len()];
            let t = 0.3 + k as f64 * 1.0;
            let alt = 1_000.0 + k as f64 * 300.0; // ~300 m/s up in demo time, to climb visibly
            let (la, lo) = travel(lat, lon, 70.0, k as f64 * 400.0);
            let temp_c = 15.0 - alt * 0.0065; // standard lapse rate
            let tc = rs::temp_count(temp_c, rf1 as f64, rf2 as f64, co0 as f64, co1 as f64, ref1, ref2);
            let ecef = rs::geodetic_to_ecef(la, lo, alt).map(|v| (v * 100.0).round() as i32);
            let frame = rs::frame(&[
                (0x79, rs::status(k, "V3920848", 2.7, i as u8, &frags[i])),
                (0x7B, rs::gpspos(ecef, [300, 0, 30_000], 9)),
                (0x7A, rs::meas([tc, ref1, ref2], [600_000, ref1, ref2], [tc, ref1, ref2], [0, 0, 0])),
            ]);
            let freq = rs::gfsk_freq(&rs::on_air_bits(&frame), rate, 2_400.0);
            bursts.push((t, Track::fm(rate, freq)));
        }
        (30.0, bursts)
    })
}

/// A 406 MHz personal locator beacon on 406.028 MHz pressing its self-test every 10 s (a real one
/// sends one burst per press), with a GPS position in Copenhagen.
fn distress_beacon() -> Emitter {
    emitter(406.028e6, 2e3, 0.05, || {
        let rate = 48_000.0;
        let bits = sdr_ch_sarsat::synth::self_test_plb(55.6761, 12.5683);
        (10.0, vec![(2.0, Track::fm(rate, sdr_ch_sarsat::synth::freq(&bits, rate)))])
    })
}

/// An Iridium satellite's ring alerts on 1626.270833 MHz, 12 kHz of Doppler: its own position
/// over Denmark and the centre of spot beam 37 on the ground, one paging a phone, every second.
fn iridium_ring_alerts() -> Emitter {
    use sdr_ch_iridium::{frame, synth};
    emitter(sdr_ch_iridium::RA_HZ + 12e3, 25e3, 0.05, || {
        let rate = 250e3;
        let track = |bits: Vec<u8>| {
            let iq = synth::iq(&bits, rate);
            Track { rate, amp: iq.iter().map(|c| c.norm()).collect(), freq: iq_to_freq(&iq, rate) }
        };
        let sat = frame::build(16, 37, frame::xyz(56.4, 10.9, 781.0), 7, &[]);
        let beam = frame::build(16, 37, frame::xyz(55.7, 12.6, 0.0), 7, &[0x0123_4567]);
        (1.0, vec![(0.1, track(sat)), (0.55, track(beam))])
    })
}

/// Aviation navaids: a VOR on 114.5 MHz seen on radial 123° (ident RSD) and an ILS localizer on
/// 110.3 MHz a little left of the course (DDM +0.05, ident IRS). 12 s loops: whole 30 Hz cycles.
fn navaids() -> [Emitter; 2] {
    use sdr_ch_vor::synth;
    let rate = 48_000.0;
    [
        emitter(114.5e6, 11e3, 0.05, move || looped(Track::am(rate, synth::vor(123.0, "RSD", 12.0, rate)))),
        emitter(110.3e6, 1.2e3, 0.05, move || looped(Track::am(rate, synth::ils(0.05, 0.4, "IRS", 12.0, rate)))),
    ]
}

/// A Graw DFM-09 radiosonde on 405.300 MHz: Manchester 2-FSK frames back to back (a 20 s flight
/// stretch, looped), climbing south of Copenhagen.
fn dfm_sonde() -> Emitter {
    use sdr_ch_sonde::{dfm, synth::Fix};
    emitter(405.3e6, 8e3, 0.06, || {
        let rate = 24_000.0;
        let fixes: Vec<(Fix, u8)> = (0..20u32)
            .map(|k| {
                let (lat, lon) = travel(55.55, 12.45, 60.0, k as f64 * 300.0);
                let fix = Fix {
                    lat,
                    lon,
                    alt: 2_000.0 + k as f64 * 250.0,
                    vel: [8.0, 5.0, 5.2],
                    time: [2026, 12, 15, 11, 30, k],
                    sats: 10,
                };
                (fix, k as u8)
            })
            .collect();
        let chips = dfm::synth::stream(&fixes, 21_304_567);
        looped(Track::fm(rate, sdr_ch_sonde::synth::gfsk_freq_at(&chips, dfm::CHIP_RATE, rate, 3_000.0)))
    })
}

/// A Meteomodem M10 radiosonde on 404.500 MHz: one biphase-mark frame a second.
fn m10_sonde() -> Emitter {
    use sdr_ch_sonde::{m10, synth::Fix};
    emitter(404.5e6, 12e3, 0.06, || {
        let rate = 48_000.0;
        let mut bursts = Vec::new();
        for k in 0..28u32 {
            let (lat, lon) = travel(55.75, 12.3, 100.0, k as f64 * 350.0);
            let fix = Fix {
                lat,
                lon,
                alt: 6_000.0 + k as f64 * 280.0,
                vel: [9.0, -3.0, 4.8],
                sats: 8,
                ..Default::default()
            };
            let frame = m10::synth::m10_frame(&fix, 2449, 214_260_000 + k * 1000, [0x02, 0x00, 0x93, 0xF2, 0x27], k as u8);
            let freq = sdr_ch_sonde::synth::gfsk_freq_at(&m10::synth::chips(&frame), m10::CHIP_RATE, rate, 5_800.0);
            bursts.push((0.6 + k as f64, Track::fm(rate, freq)));
        }
        (30.0, bursts)
    })
}

/// A GSM 900 beacon carrier (C0) on 947.0 MHz (ARFCN 60) broadcasting System Information: a Danish
/// (MCC 238, MNC 20) cell, LAC 0x0A2C, Cell ID 0x1D4C, with a neighbour list. The decoder reads
/// only this public broadcast — never calls, messages or any subscriber identity.
fn gsm_cell() -> Emitter {
    use sdr_ch_cellscan::{gsm, synth};
    use sdr_ch_gsm::si::set_bitmap0;
    emitter(947.0e6, 125e3, 0.25, || {
        // SI3 (type 0x1B): CI 0x1D4C, LAI = MCC 238 / MNC 20 / LAC 0x0A2C, then control-channel and
        // cell-selection parameters (CCCH non-combined, T3212 = 30 decihours, RXLEV-ACCESS-MIN 20).
        let mut si3 = [0x2Bu8; 23];
        si3[..16].copy_from_slice(&[0x49, 0x06, 0x1B, 0x1D, 0x4C, 0x32, 0xF8, 0x02, 0x0A, 0x2C, 0xA0, 0x02, 0x1E, 0x2B, 0x05, 0x14]);
        // SI2 (type 0x1A): neighbour BCCH ARFCNs as a bitmap-0 Neighbour Cell Description.
        let mut si2 = [0x2Bu8; 23];
        si2[..3].copy_from_slice(&[0x49, 0x06, 0x1A]);
        si2[3..19].copy_from_slice(&set_bitmap0(&[1, 23, 60, 100, 124]));

        let rate = gsm::RATE;
        let mut rng = synth::Rng::new(7);
        // Clean, constant-envelope GMSK (the demo adds its own noise); 3 control multiframes looped.
        let bits = synth::c0_bits(0x2D, &[si3, si2], 1000 * 51 + 37, 51 * 3, &mut rng);
        let iq = synth::gmsk(&bits, rate, 0.0);
        // Instantaneous frequency (Hz): GMSK is constant-envelope, so the FM track is lossless.
        let freq: Vec<f32> = (0..iq.len())
            .map(|i| {
                let d = if i + 1 < iq.len() { iq[i + 1] * iq[i].conj() } else { Complex32::new(1.0, 0.0) };
                (d.arg() as f64 * rate / TAU) as f32
            })
            .collect();
        looped(Track::fm(rate, freq))
    })
}

/// A TETRA (TMO) cell on 390.0 MHz: SYNC/SYSINFO (air-interface encryption off), an SDS text, a LIP
/// position, an unencrypted group call (decoded to speech), and an **encrypted** call whose setup is
/// flagged and whose traffic the decoder leaves silent. Continuous π/4-DQPSK downlink, looped.
fn tetra_cell() -> Emitter {
    use sdr_ch_tetra::{acelp, pdu, synth};
    emitter(390.0e6, 12.5e3, 0.08, || {
        let rate = 96_000.0;
        let (mcc, mnc, cc, carrier, la) = (238u16, 1000u16, 5u8, 3600u16, 42u16);
        // 137 ACELP bits that drive the voiced synthesiser (made-up SSIs above real ranges).
        let speech: Vec<bool> = (0..acelp::FRAME_BITS).map(|i| i % 3 == 0 || i % 7 == 1).collect();
        let ndb = |ssi, um, cmce: &[bool]| synth::ndb_resource(mcc, mnc, cc, ssi, um, 0, cmce);
        let mut d = Vec::new();
        // One signalling + traffic cycle; the SB at the start re-syncs the loop each period.
        d.extend(synth::sb_burst(cc, mcc, mnc, carrier, la, false));
        d.extend(ndb(238, None, &pdu::cmce_sds_text(16_000_101, 130, 1, "RustSDR TETRA OK")));
        d.extend(ndb(0, None, &pdu::cmce_lip(16_000_101, 55.6761, 12.5683)));
        // Unencrypted group call on usage marker 6.
        d.extend(ndb(238, Some(6), &pdu::cmce_setup(1, 16_000_202, false)));
        d.extend(ndb(238, Some(6), &pdu::cmce_tx_granted(1, 16_000_202, false)));
        for _ in 0..10 {
            d.extend(synth::tch_burst(mcc, mnc, cc, 6, &speech));
        }
        d.extend(ndb(238, None, &pdu::cmce_release(1)));
        // Encrypted call on usage marker 7: flagged, traffic kept silent by the decoder.
        d.extend(ndb(238, Some(7), &pdu::cmce_setup(2, 16_000_303, true)));
        for _ in 0..10 {
            d.extend(synth::tch_burst(mcc, mnc, cc, 7, &speech));
        }
        d.extend(ndb(238, None, &pdu::cmce_release(2)));
        let freq = iq_to_freq(&synth::modulate(&d, rate, 0.0), rate);
        looped(Track::fm(rate, freq))
    })
}

/// A room bug for the Sweep tab: a narrow FM carrier that never stops, on 142.35 MHz (no
/// broadcast or common service there), carrying quiet room sound; and its 2nd harmonic on
/// 284.7 MHz, 12 dB weaker, as a cheap transmitter leaks.
fn room_bug(hz: f64, level: f32) -> Emitter {
    emitter(hz, 6e3, level, || {
        let rate = 16_000.0;
        looped(Track::fm(rate, voice(42, 8.0, rate).iter().map(|s| 2.5e3 * 0.3 * s).collect()))
    })
}

/// A TETRA handset on the uplink (382.3125 MHz) coming closer: one 14.2 ms burst per 56.7 ms frame,
/// noise-like ±8 kHz, its level rising 40 dB over a minute; then it starts far away again.
fn tetra_handset() -> Emitter {
    // On the 25 kHz raster, and as wide as TETRA's π/4-DQPSK (about 18 kHz).
    emitter(382.3125e6, 12.5e3, 0.1, || {
        let (rate, secs) = (4_000.0, 60.0);
        let mut r = Rng(9);
        let n = (rate * secs) as usize;
        let freq = (0..n).map(|_| r.range(-9e3, 9e3) as f32).collect();
        let amp = (0..n)
            .map(|i| {
                let t = i as f64 / rate;
                let on = (t % 0.056_67) < 0.014_17;
                if on { 10f64.powf((t / secs - 1.0) * 2.0) as f32 } else { 0.0 }
            })
            .collect();
        (secs, vec![(0.0, Track { rate, freq, amp })])
    })
}

// (ICAO, callsign, lat, lon, altitude ft, kn, track, ft/min)
type Plane = (u32, &'static str, f64, f64, f64, f64, f64, f64);
const PLANES: [Plane; 4] = [
    (
        0x45AC2D, "SAS1234", 55.40, 12.25, 7000.0, 220.0, 45.0, -800.0,
    ),
    (
        0x47A1B2, "NAX5RT", 55.63, 12.64, 3000.0, 280.0, 330.0, 2000.0,
    ),
    (0x3C6589, "DLH8VX", 55.50, 11.60, 37000.0, 460.0, 80.0, 0.0),
    (
        0x4CA7B5, "RYR42KD", 55.95, 12.90, 25000.0, 420.0, 200.0, 0.0,
    ),
];

/// Aircraft around Copenhagen on 1090 MHz: positions (even/odd) every 0.5 s, velocity every
/// second, identification every 5 s, flying a 240 s loop.
fn aircraft() -> Vec<Emitter> {
    const LOOP_S: f64 = 240.0;
    PLANES
        .iter()
        .enumerate()
        .map(|(p, &(icao, call, lat, lon, alt, kn, trk, vr))| {
            emitter(1090e6, 1.2e6, 0.25, move || {
                let rate = 4e6;
                let at = |t: f64| {
                    (
                        travel(lat, lon, trk, kn * 0.5144 * t),
                        (alt + vr * t / 60.0).max(500.0) as i32,
                    )
                };
                let mut bursts = Vec::new();
                let mut t = 0.05 + p as f64 * 0.113;
                let mut k = 0usize;
                while t < LOOP_S {
                    let ((la, lo), a) = at(t);
                    let bits = match k % 10 {
                        3 | 8 => adsb::velocity(icao, kn, trk, vr as i32),
                        5 if k % 20 == 5 => adsb::identification(icao, call),
                        _ => adsb::position(icao, la, lo, a, k % 2 == 1),
                    };
                    bursts.push((
                        t,
                        Track::am(
                            rate,
                            adsb::pulses(&bits, rate).into_iter().chain([0.0]).collect(),
                        ),
                    ));
                    t += 0.25;
                    k += 1;
                }
                (LOOP_S, bursts)
            })
        })
        .collect()
}

/// Two light aircraft on UAT (978 MHz, the US general-aviation link): a long frame with
/// position, velocity and callsign every second, flying a 120 s loop.
fn uat_aircraft() -> Vec<Emitter> {
    use sdr_ch_adsb::uat;
    const LOOP_S: f64 = 120.0;
    [(0xA1_B2C3u32, "N978RS", 55.70, 12.45, 4_500, 110.0, 45.0), (0xA4_D5E6, "N42UAT", 55.55, 12.70, 2_500, 90.0, 300.0)]
        .into_iter()
        .enumerate()
        .map(|(p, (icao, call, lat, lon, alt, kn, trk))| {
            emitter(978e6, 0.7e6, 0.2, move || {
                let rate = 4.0 * uat::BIT_RATE;
                let (n, e) = ((kn * f64::to_radians(trk).cos()).round() as i32, (kn * f64::to_radians(trk).sin()).round() as i32);
                let mut bursts = Vec::new();
                let mut t = 0.3 + p as f64 * 0.47;
                while t < LOOP_S {
                    let (la, lo) = travel(lat, lon, trk, kn * 0.5144 * t);
                    let frame = uat::encode(&uat::synth::airborne(icao, call, la, lo, alt, n, e));
                    bursts.push((t, Track::fm(rate, uat::synth::frequency(&frame, rate))));
                    t += 1.0;
                }
                (LOOP_S, bursts)
            })
        })
        .chain(std::iter::once(fisb_station()))
        .collect()
}

/// A FIS-B ground station on 978 MHz every 2 s: one uplink with made-up weather reports, and one
/// with a rain shower (six regional NEXRAD blocks) and a TFR polygon south of Copenhagen.
fn fisb_station() -> Emitter {
    use sdr_ch_adsb::{fisb, uat};
    emitter(978e6, 0.7e6, 0.2, || {
        let rate = 4.0 * uat::BIT_RATE;
        let reports = ["METAR EKRS 121850Z 24012KT 9999 FEW030 08/03 Q1012", "TAF EKRS 121700Z 1218/1318 24012KT 9999 SCT030"];
        let text = uat::encode_uplink(&fisb::synth::uplink(55.62, 12.65, &reports, 18, 50));
        // A blob of rain 96 × 8 bins across 3 × 2 blocks, strongest in the middle.
        let mut apdus: Vec<Vec<u8>> = (0..6)
            .map(|b| {
                let (bx, by) = (b % 3, b / 3);
                let levels: [u8; 128] = std::array::from_fn(|i| {
                    let (x, y) = ((bx * 32 + i % 32) as f64 - 48.0, (by * 4 + i / 32) as f64 - 4.0);
                    (6.5 - (x * x / 4.0 + y * y * 16.0).sqrt() / 2.0).clamp(0.0, 7.0) as u8
                });
                let (lat, lon) = (55.25 - by as f64 * 4.0 / 60.0, 11.3 + bx as f64 * 0.8);
                fisb::synth::apdu(63, 18, 50, &fisb::synth::nexrad(lat, lon, &levels))
            })
            .collect();
        let tfr = [(55.55, 12.55), (55.62, 12.55), (55.62, 12.70), (55.55, 12.70)];
        apdus.push(fisb::synth::apdu(8, 18, 0, &fisb::synth::tfr(4321, &tfr, 3_000, (18, 0), (22, 0))));
        let gfx = uat::encode_uplink(&fisb::synth::uplink_with(55.62, 12.65, &apdus));
        (2.0, vec![(0.8, Track::fm(rate, uat::synth::frequency(&text, rate))), (1.6, Track::fm(rate, uat::synth::frequency(&gfx, rate)))])
    })
}

/// The same flights on the data links: ACARS on 131.725 MHz (AM) and VDL2 on 136.975 MHz, every
/// 20 s. (registration, ACARS flight id with the IATA airline code) per entry of `PLANES`.
fn datalink() -> Vec<Emitter> {
    use sdr_ch_acars::synth::{self as dl, Message};
    const IDS: [(&str, &str); 4] = [
        ("OY-RSD", "SK1234"),
        ("LN-RSD", "DY5RT"),
        ("D-ARSD", "LH8VX"),
        ("EI-RSD", "FR42KD"),
    ];
    let msg = |p: usize, label: &str, n: &str, text: &str| {
        Message::downlink(IDS[p].0, IDS[p].1, label, n, text)
    };
    let acars = emitter(131.725e6, 6e3, 0.06, move || {
        let rate = 24_000.0;
        let am = |m: Message| Track::am(rate, dl::acars_envelope(&m, rate));
        (
            20.0,
            vec![
                (
                    2.0,
                    am(msg(0, "H1", "M01A", "#DFBPER/ETA EKCH 1432 FOB 042")),
                ),
                (6.0, am(msg(2, "5Z", "M02A", "OS EKCH /GATE B4"))),
                (11.0, am(msg(3, "Q0", "M03A", ""))),
            ],
        )
    });
    let vdl2 = emitter(136.975e6, 12.5e3, 0.06, move || {
        let rate = 84_000.0;
        let burst = |p: usize, m: Message| {
            let iq = dl::vdl2_burst(PLANES[p].0, 0x10_2030, &m, rate);
            Track {
                rate,
                freq: iq_to_freq(&iq, rate),
                amp: iq.iter().map(|c| c.norm()).collect(),
            }
        };
        (
            20.0,
            vec![
                (
                    1.0,
                    burst(0, msg(0, "H1", "M04A", "POS N55240E012150 FL070")),
                ),
                (4.0, burst(1, msg(1, "Q1", "M05A", "OUT 1405 OFF 1412"))),
                (8.5, burst(2, msg(2, "H1", "M06A", "WX REQ EKCH ESSA"))),
            ],
        )
    });
    vec![acars, vdl2]
}

/// HFDL on the USB dial `hz` (the bursts sit 1440 Hz above it): ground station `gs`'s squitter
/// every 32 s, `at` s into the period, and one aircraft's performance report and ACARS message
/// 4 s later.
fn hfdl(hz: f64, gs: u8, at: f64) -> Emitter {
    use sdr_ch_acars::synth::{self as dl, Message, hfdl_pdu as pdu};
    emitter(hz + 1_440.0, 1.2e3, 0.03, move || {
        let rate = 12_000.0;
        let track = |iq: Vec<Complex32>| Track { rate, freq: iq_to_freq(&iq, rate), amp: vec![1.0; iq.len()] };
        let m = Message::downlink("EI-RSD", "FR42KD", "H1", "D07A", "POS N53200W015100 FL360");
        let mpdu = pdu::downlink(gs, 0x21, &[pdu::performance("RYR42KD", 53.33, -15.17), pdu::acars(&dl::encode(&m))]);
        (32.0, vec![(at, track(dl::hfdl_burst(&pdu::squitter(gs, 1, 52), 300, rate))), (at + 4.0, track(dl::hfdl_burst(&mpdu, 1200, rate)))])
    })
}

/// Pictures on shortwave: a Martin M1 SSTV test card on 14.230 MHz (USB dial; the tones sit
/// 1.1–2.3 kHz above it) and a weather-fax chart on 7.880 MHz (carrier ±400 Hz; receivers dial
/// 1.9 kHz below it, USB).
fn pictures() -> [Emitter; 2] {
    [
        emitter(14.230e6, 2_500.0, 0.01, || {
            let t = sstv_track();
            (t.duration() + 15.0, vec![(0.0, t)])
        }),
        emitter(7.880e6, 500.0, 0.01, || {
            let t = fax_track();
            (t.duration() + 20.0, vec![(0.0, t)])
        }),
    ]
}

fn sstv_track() -> Track {
    use sdr_ch_sstv::synth::{freq, sstv, test_card};
    let m = sdr_ch_sstv::mode_by_name("Martin M1").expect("Martin M1 is a known mode");
    let rate = 8_000.0;
    let tones = sstv(m, m.lines(), |x, y| test_card(x, y, m.width, m.height));
    Track::fm(rate, freq(&tones, rate))
}

/// Isobars and a lat/lon grid, black on white, as audio frequency − 1900 Hz.
fn fax_track() -> Track {
    use sdr_ch_sstv::synth::{fax, freq};
    let chart = |x: f64, y: usize| {
        let (u, v) = (x * 4.0, y as f64 / 60.0);
        let p =
            1.3 * (u + 0.7 * v).sin() + (0.6 * u - 1.1 * v).cos() + 0.5 * (1.7 * u + 0.4 * v).sin();
        let isobar = ((p * 4.0).fract().abs() - 0.5).abs() > 0.44;
        let grid = (x * 18.0).fract() < 0.004 || y.is_multiple_of(40);
        if isobar || grid { 0 } else { 255 }
    };
    let rate = 12_000.0;
    let f = freq(&fax(576, 10.0, 240, chart), rate)
        .into_iter()
        .map(|f| f - 1_900.0)
        .collect();
    Track::fm(rate, f)
}

/// A transmitter stored as complex baseband (for signals a frequency/amplitude track cannot carry,
/// like OFDM): `build` gives its rate and one period, which loops. Built while inside the span.
pub struct IqEmitter {
    pub hz: f64,
    pub half_bw: f64,
    pub level: f32,
    pub build: fn() -> (f64, Vec<Complex32>),
    pub built: Option<(f64, Vec<Complex32>)>,
    pub phase: u32,
}

pub fn iq_all() -> Vec<IqEmitter> {
    vec![dab_ensemble(), drm_station(), gnss_l1(), stdc_egc(), aero_p_channel(), sgb_beacon(), qpsk31(), mondrian_station(), test_screen(), qo100_beacon(), zigbee_915(), zwave_lr(912e6), zwave_lr(920e6), dji_drone(2414.5e6), dji_drone(5741.5e6), sigfox(868.0688e6, || sigfox_copy(1)), sigfox(868.1423e6, || sigfox_copy(2)), sigfox(868.2015e6, || sigfox_copy(3)), wifi_ap(2412e6, || wifi_beacons(1)), wifi_ap(2462e6, || wifi_beacons(11))]
}

/// A Zigbee switch on 906 MHz (IEEE 802.15.4 channel 1, BPSK at 600 kchip/s, 40 kbit/s): an
/// On/Off command to the coordinator every 2 s.
fn zigbee_915() -> IqEmitter {
    IqEmitter { hz: 906e6, half_bw: 600e3, level: 0.05, build: || zigbee_bpsk(600e3), built: None, phase: 0 }
}

/// [`zigbee_915`]'s switch on 868.3 MHz (channel 0, 300 kchip/s, 20 kbit/s), at the even seconds,
/// clear of the 868 MHz home-automation bursts.
pub(super) fn zigbee_868() -> IqEmitter {
    IqEmitter { hz: 868.3e6, half_bw: 300e3, level: 0.05, build: || zigbee_bpsk(300e3), built: None, phase: 0 }
}

fn zigbee_bpsk(chip_rate: f64) -> (f64, Vec<Complex32>) {
    use sdr_ch_packets::{zigbee, zigbee_subghz::synth};
    let rate = 2.4e6;
    let f = zigbee::synth::zigbee_data(0x1A62, 0x4F21, 0x0000, false, 0x0006);
    let mut iq = synth::bpsk(&synth::ppdu_bits(&f), chip_rate, rate, 0.0);
    iq.resize((2.0 * rate) as usize, Complex32::default());
    (rate, iq)
}

/// One copy of a Sigfox sensor's message on `hz`: device 002BEEF1 sends DEADBEEF as sequence number
/// 1234, its three copies one after the other on three frequencies of the 868.13 MHz band, every 8 s.
fn sigfox(hz: f64, build: fn() -> (f64, Vec<Complex32>)) -> IqEmitter {
    IqEmitter { hz, half_bw: 200.0, level: 0.02, build, built: None, phase: 0 }
}

/// Copy `copy` (1–3) of [`sigfox`]'s message, 1.7 s after the one before.
fn sigfox_copy(copy: u8) -> (f64, Vec<Complex32>) {
    use sdr_ch_packets::sigfox::synth;
    // 8 kHz: the demo's linear interpolation leaves images 38 dB down.
    let rate = 8e3;
    let mut iq = vec![Complex32::default(); (0.2 * rate + 1.7 * rate * (copy - 1) as f64) as usize];
    iq.extend(synth::iq(&synth::frame(0x002B_EEF1, 1234, &[0xDE, 0xAD, 0xBE, 0xEF], copy, &[]), rate, 0.0));
    iq.resize((8.0 * rate) as usize, Complex32::default());
    (rate, iq)
}

/// A Wi-Fi access point on 2.4 GHz channel 1 or 11 (`hz`), sending its beacon at 1 Mbit/s DSSS
/// (none on channel 6: the drone control link hops there).
fn wifi_ap(hz: f64, build: fn() -> (f64, Vec<Complex32>)) -> IqEmitter {
    IqEmitter { hz, half_bw: 11e6, level: 0.1, build, built: None, phase: 0 }
}

/// [`wifi_ap`]'s beacons, network "RustSDR demo ch N", every 51.2 ms (real ones: every 102.4 ms),
/// 7 ms into each period: clear of the other 2.4 GHz demo bursts, which come on whole 50 ms steps.
fn wifi_beacons(channel: u8) -> (f64, Vec<Complex32>) {
    use sdr_ch_packets::wifi::synth;
    let rate = 22e6;
    let mpdu = synth::beacon([0x02, 0x5D, 0x52, 0x00, 0x00, channel], &format!("RustSDR demo ch {channel}"), channel);
    let mut iq = vec![Complex32::default(); (0.007 * rate) as usize];
    iq.extend(synth::iq(&synth::ppdu_bits(&mpdu), rate, 0.0));
    iq.resize((0.0512 * rate) as usize, Complex32::default());
    (rate, iq)
}

/// A Z-Wave Long Range sensor on `hz` (912 MHz channel A or 920 MHz channel B): node 1234 of
/// network C0FFEE01 sends a Basic Set at 14 dBm to the controller every 2 s.
fn zwave_lr(hz: f64) -> IqEmitter {
    IqEmitter {
        hz,
        half_bw: 600e3,
        level: 0.05,
        build: || {
            use sdr_ch_packets::zwave_lr::synth;
            let rate = 1.6e6;
            let f = synth::singlecast(0xC0FF_EE01, 1234, 1, 7, 14, &[0x20, 0x01, 0x63]);
            let mut iq = synth::iq(&f, rate, 0.0);
            iq.resize((2.0 * rate) as usize, Complex32::default());
            (rate, iq)
        },
        built: None,
        phase: 0,
    }
}

/// The QO-100 wideband transponder's DVB-S2 beacon (10491.5 MHz) as a 9750 MHz LNB hands it on,
/// at 741.5 MHz: QPSK 4/5 at 1.5 MS/s with the test stream's two services.
fn qo100_beacon() -> IqEmitter {
    IqEmitter { hz: 741.5e6, half_bw: 1.02e6, level: 0.02, build: sdr_ch_datv::synth::demo_beacon, built: None, phase: 0 }
}

/// A DRM (Digital Radio Mondiale) HF broadcast on 3965 kHz (a real DRM30 frequency), robustness
/// mode B, spectrum occupancy 3 (10 kHz): station "RustSDR DRM", one HE-AAC service. Ten super
/// frames (12 s) loop. On real hardware this needs the RTL-SDR direct-sampling mode or an
/// upconverter; the demo radio synthesises it directly. The audio is placeholder access units
/// (the tree has no AAC encoder), so it decodes as concealed silence — the station info,
/// constellation and lock state are real.
fn drm_station() -> IqEmitter {
    IqEmitter {
        hz: 3_965_000.0,
        half_bw: 6e3,
        level: 0.06,
        build: || {
            use sdr_ch_drm::frame::{Codec, Service, Station};
            let station = Station {
                language: "eng".into(),
                country: "DK".into(),
                services: vec![Service {
                    id: 0x1A01,
                    label: "RustSDR DRM".into(),
                    audio: true,
                    codec: Codec::HeAac,
                    dac_rate: 24_000,
                    sbr: true,
                    stereo: false,
                    ps: false,
                    text: true,
                    stream: 0,
                    usac_config: Vec::new(),
                }],
                ..Default::default()
            };
            let aus: Vec<Vec<u8>> = (0..5).map(|k| vec![0x21, k, 0xAB, 0xCD, 0xEF, 0x10, 0x20]).collect();
            let stream = sdr_ch_drm::frame::super_frame(&aus);
            let mut iq = sdr_ch_drm::synth(sdr_ch_drm::modes::Mode::B, &station, &[stream], "Welcome to the RustSDR DRM demo", 10);
            // The OFDM synthesis is not unit power; scale it so `level` is its RMS, like the others.
            let rms = (iq.iter().map(|z| z.norm_sqr()).sum::<f32>() / iq.len() as f32).sqrt();
            iq.iter_mut().for_each(|z| *z /= rms);
            (sdr_ch_drm::modes::RATE, iq)
        },
        built: None,
        phase: 0,
    }
}

/// A test screen for Survey › This computer › Screen: the radiated pixel stream of an 80 × 48
/// picture in 100 × 60 totals at 50 Hz (a 300 kHz pixel clock), heard on its 1000th harmonic at
/// 300 MHz. Five frames loop.
fn test_screen() -> IqEmitter {
    IqEmitter {
        hz: 300e6,
        half_bw: 300e3,
        level: 0.03,
        build: || {
            use sdr_dsp::tempest::{DEMO_ACTIVE, DEMO_SCREEN, screen_frame, test_picture};
            let frame = screen_frame(&DEMO_SCREEN, DEMO_ACTIVE, &test_picture(DEMO_ACTIVE.0, DEMO_ACTIVE.1), 2);
            (DEMO_SCREEN.pixel_hz() * 2.0, frame.repeat(5).into_iter().map(|a| Complex32::new(a, 0.0)).collect())
        },
        built: None,
        phase: 0,
    }
}

/// GPS L1 C/A + Galileo E1 on the shared L1 centre (1575.42 MHz): a handful of satellites, each at
/// its own code phase and Doppler, looping every 20 ms. Enough for the GNSS card to acquire and
/// fill the sky plot. (A real fix also needs the 30 s navigation message, not synthesised here.)
fn gnss_l1() -> IqEmitter {
    IqEmitter {
        hz: 1_575_420_000.0,
        half_bw: 2_000_000.0,
        level: 0.06,
        build: || (4_000_000.0, sdr_ch_gnss::synth::scene(4_000_000.0)),
        built: None,
        phase: 0,
    }
}

/// Inmarsat STD-C EGC on the AOR-W NCS common channel (1537.70 MHz): one SafetyNET NAVAREA warning
/// broadcast as a 0xB1/0xB2 double header, looped as one 8.64 s TDM frame (BPSK, 1200 sym/s). Weak,
/// narrowband — an L-band signal needing a patch/helix + LNA in the real world.
fn stdc_egc() -> IqEmitter {
    IqEmitter {
        hz: 1537.70e6,
        half_bw: 4_000.0,
        level: 0.06,
        build: || (48_000.0, sdr_ch_stdc::synth::demo_frame_iq(48_000.0, 1)),
        built: None,
        phase: 0,
    }
}

/// QPSK31 on 20 m, 2.2 kHz above the 14.070 MHz dial, beside the BPSK signals.
fn qpsk31() -> IqEmitter {
    IqEmitter {
        hz: 14.0722e6,
        half_bw: 50.0,
        level: 0.01,
        build: || {
            let rate = 2_000.0;
            let mut iq = sdr_ch_psk::synth::qpsk("QPSK31 test de OZ9QPK OZ9QPK k\n", 31.25, rate);
            iq.extend(vec![Complex32::default(); (3.0 * rate) as usize]);
            (rate, iq)
        },
        built: None,
        phase: 0,
    }
}

/// A Mondrian digital voice station on the 20 m FreeDV dial (14.236 MHz, USB): 10 s overs with its
/// station ID (W1MDR, FN31) and an end marker, then 3 s quiet. The voice carriers hold made-up
/// values (the tree has no speech encoder), so the ID, SNR and lock are real and the voice is not.
fn mondrian_station() -> IqEmitter {
    IqEmitter {
        hz: 14.2375e6,
        half_bw: 1_300.0,
        level: 0.01,
        build: || {
            let mut tx = mondrian::tx::Transmitter::new();
            tx.set_id("W1MDR", "FN31").expect("a valid callsign");
            let mut iq = Vec::new();
            for n in 0..4 * 83 {
                tx.push(&std::array::from_fn(|i| ((n * 88 + i) * 7919 % 1000) as f32 / 500.0 - 1.0), &mut iq);
            }
            tx.end(&mut iq);
            iq.resize(iq.len() + 3 * 8000, Complex32::default());
            // The dial is 1.5 kHz below the emitter's centre; unit RMS like the others.
            let rms = (iq.iter().map(|z| z.norm_sqr()).sum::<f32>() / iq.len() as f32).sqrt();
            let to = |(i, z): (usize, &Complex32)| z / rms * Complex32::from_polar(1.0, (-2.0 * std::f64::consts::PI * 1500.0 * i as f64 / 8000.0) as f32);
            (mondrian::MODEM_RATE, iq.iter().enumerate().map(to).collect())
        },
        built: None,
        phase: 0,
    }
}

/// A second-generation 406 MHz beacon (spread spectrum on 406.050 MHz) self-testing every 10 s:
/// a Danish EPIRB with its position.
fn sgb_beacon() -> IqEmitter {
    IqEmitter {
        hz: 406.05e6,
        half_bw: 40e3,
        level: 0.05,
        build: || {
            use sdr_ch_sarsat::sgb;
            let rate = 4.0 * sgb::CHIP_RATE;
            let bits = sgb::synth::message(219, 230, 573, 1, 55.7, 12.6);
            let mut iq = vec![Complex32::default(); (10.0 * rate) as usize];
            let at = (5.0 * rate) as usize;
            for (k, z) in sgb::synth::burst(&bits, true, rate).into_iter().enumerate() {
                iq[at + k] = z;
            }
            (rate, iq)
        },
        built: None,
        phase: 0,
    }
}

/// Inmarsat Classic Aero P-channel at 1200 bit/s on 1545.035 MHz: a ground station sends an
/// ACARS weather uplink to OY-RSD, looped (about 5 s of frames). Weak and narrow, like STD-C.
fn aero_p_channel() -> IqEmitter {
    IqEmitter {
        hz: 1545.035e6,
        half_bw: 2_000.0,
        level: 0.06,
        build: || {
            use sdr_ch_acars::synth::{Message, aero_channel};
            let m = Message { block: 'A', ..Message::downlink("OY-RSD", "", "QD", "", "METAR EKCH 35005KT CAVOK 10/04 Q1023") };
            (24_000.0, aero_channel(0x45AC2D, 0x82, &m, 1200.0, 24_000.0))
        },
        built: None,
        phase: 0,
    }
}

/// DAB on block 5A (174.928 MHz, the DAB card's first block): ensemble "RustSDR DAB" with an MPEG Layer II service playing a
/// 1 kHz tone and a DAB+ service, both with a dynamic label. Five transmission frames (480 ms) loop.
fn dab_ensemble() -> IqEmitter {
    IqEmitter {
        hz: 174.928e6,
        // Mixed in only while its centre is in view: the next block's edge would fold into the span.
        half_bw: 1.0,
        level: 0.05,
        build: || {
            let iq = sdr_ch_dab::synth::ensemble(
                0xC0DE,
                "RustSDR DAB",
                &sdr_ch_dab::synth::demo_services(),
                5,
            );
            (2_048_000.0, iq)
        },
        built: None,
        phase: 0,
    }
}
