//! A signal for every band of every decoder card: the scene transmitters again on the other
//! channels the cards offer (moved copies, built only once inside the span like the rest), and the
//! kinds the scenes lack: AM amateur TV on 70 cm, BLE on channels 38/39, Zigbee (and its 868.3 MHz BPSK), FT4, FST4, FST4W, JT65, JT9, MSK144, MF DSC, DWD
//! RTTY, a wM-Bus S1 meter, nRF24 links, an ANT+ heart-rate strap, MeshCore, FM SSTV (with tone calls on 145.500 MHz) and GLONASS.

use super::*;

/// The copies and the new kinds, to go with [`super::all`].
pub fn all() -> Vec<Emitter> {
    let mut v = extra();
    for (lo, hi, to) in [
        // JS8, FT8 and WSPR dials of the other bands (the 40 / 20 m stations moved along).
        (7.078e6, 7.0805e6, &[3.578e6, 10.130e6, 18.104e6, 21.078e6, 28.078e6][..]),
        (7.074e6, 7.0765e6, &[3.573e6, 10.136e6, 18.1e6, 21.074e6, 28.074e6, 50.313e6]),
        (14.0956e6, 14.0986e6, &[0.4742e6, 1.8366e6, 3.5686e6, 5.3647e6, 7.0386e6, 10.1387e6, 18.1046e6, 21.0946e6, 24.9246e6, 28.1246e6, 50.293e6]),
        (14.08e6, 14.0825e6, &[7.04e6, 3.59e6]),
        // SSTV dials, and the weather-fax carriers 1.9 kHz above theirs.
        (14.23e6, 14.2301e6, &[14.233e6, 7.171e6, 3.735e6, 144.5e6]),
        (7.88e6, 7.8801e6, &[3.855e6, 13.8825e6]),
        (518e3, 518.1e3, &[490e3, 4209.5e3]),
        // FPV video on the other channels.
        (5658e6, 5658.1e6, &[5769e6, 5865e6, 5917e6]),
        // One 433.92 MHz remote (the KaKu switch) on each other 433 MHz choice and at 315 MHz; the
        // blind motor at 915 MHz.
        (433.92e6, 433.921e6, &[433.3e6, 433.42e6, 434.42e6, 315.06e6]),
        (868.3e6, 868.301e6, &[915e6]),
        (868.4e6, 868.401e6, &[908.4e6]),
        (869.85e6, 869.851e6, &[916e6]),
        (144.8e6, 144.8001e6, &[144.39e6, 145.825e6]),
        (405.1e6, 405.1001e6, &[401e6, 403e6, 404e6, 405.9e6]),
        (390e6, 390.0001e6, &[393e6, 412e6, 420e6]),
        (131.725e6, 131.7251e6, &[131.525e6, 131.825e6]),
        (136.975e6, 136.9751e6, &[136.725e6, 136.775e6, 136.875e6]),
        (439.9875e6, 439.9876e6, &[466.075e6]),
        (438.6125e6, 438.6126e6, &[433.45e6]),
        (446.103125e6, 446.1032e6, &[446.153125e6]),
        (869.525e6, 869.5251e6, &[433.875e6, 906.875e6]),
        // The GSM cell on every GSM 900 / E-GSM channel the cards offer, and on DCS 1800.
        (947e6, 947.0001e6, &[925.2e6, 930.2e6, 934.8e6, 935.2e6, 939e6, 943e6, 951e6, 955e6, 959e6, 1805.2e6]),
        // The DVB-T multiplex (its 32 sub-band emitters span ±4.6 MHz) on UHF channels 21 and 48.
        (541e6, 551e6, &[469e6, 685e6]),
    ] {
        v.extend(copy(lo, hi, to));
    }
    // The idle DECT base on the other carriers, mixed in only while its centre is in view: one just
    // outside the 4 MS/s span would fold onto the carriers inside it.
    let carriers = [0, 1, 2, 3, 6, 7, 8, 9].map(sdr_ch_dect::carrier_hz);
    let base = sdr_ch_dect::carrier_hz(4);
    v.extend(copy(base, base + 1.0, &carriers).into_iter().map(|e| Emitter { half_bw: 1.0, ..e }));
    v
}

/// Fresh copies of the scene transmitters in `lo..hi` Hz, moved so `lo` lands on each of `to`.
fn copy(lo: f64, hi: f64, to: &[f64]) -> Vec<Emitter> {
    to.iter()
        .flat_map(|&t| {
            super::all()
                .into_iter()
                .filter(|e| (lo..hi).contains(&e.hz))
                .map(move |mut e| {
                    e.hz += t - lo;
                    e
                })
        })
        .collect()
}

/// The kinds the scenes lack.
pub fn extra() -> Vec<Emitter> {
    let mut v = vec![
        atv_70cm(),
        drone_on(38),
        drone_on(39),
        wsjt(7.0475e6, 1_000.0, ft8::Mode::Ft4),
        wsjt(14.08e6, 1_000.0, ft8::Mode::Ft4),
        wsjt(136e3, 1_000.0, ft8::Mode::Fst4(60)),
        wsjt(474.2e3, 1_000.0, ft8::Mode::Fst4(60)),
        wsjt(136e3, 1_500.0, ft8::Mode::Fst4w(120)),
        jt(14.076e6, jt::Mode::Jt65A),
        jt(7.076e6, jt::Mode::Jt65A),
        jt(14.078e6, jt::Mode::Jt9),
        msk144(50.38e6),
        dwd_rtty(),
        dsc_mf(),
        wmbus_s1(),
        meshcore(869.618e6, 8),
        meshcore(910.525e6, 7),
        calling_2m(),
        iss_sstv(),
    ];
    v.extend([2405e6, 2425e6, 2450e6, 2475e6, 2480e6].map(zigbee));
    v.extend([nrf24_links(), ant_heart_rate()]);
    v
}

/// nRF24 on channel 76 (2476 MHz), every 4 s between the Zigbee frames on 2475 MHz: a MySensors
/// node reporting 21.5 °C at 250 kbit/s, then an RF24-library link sending 12 bytes at 1 Mbit/s.
fn nrf24_links() -> Emitter {
    use sdr_ch_packets::nrf24::synth::{bits, freq, mysensors_float};
    emitter(2476e6, 0.8e6, 0.1, || {
        let rate = 4e6;
        let node = bits(&[0xA8, 0xA8, 0xE1, 0xFC, 0x05], Some((1, false)), &mysensors_float(5, 1, 0, 21.5), true);
        let link = bits(&[0xE7, 0xE7, 0xE7, 0xE7, 0xE7], Some((2, false)), b"RustSDR demo", true);
        (4.0, vec![(1.25, Track::fm(rate, freq(&node, "250k", rate))), (3.25, Track::fm(rate, freq(&link, "1M", rate)))])
    })
}

/// An ANT+ heart-rate strap on 2457 MHz, four messages a second, 72–75 bpm.
fn ant_heart_rate() -> Emitter {
    use sdr_ch_packets::ant::synth::{bits, freq, heart_rate};
    emitter(2457e6, 0.6e6, 0.1, || {
        let rate = 4e6;
        let bursts = (0..8u8).map(|k| (0.05 + k as f64 * 0.25, Track::fm(rate, freq(&bits(&heart_rate(0x2B5D, k, 72 + k / 2)), rate)))).collect();
        (2.0, bursts)
    })
}

/// Amateur TV on 70 cm (434.25 MHz): the test card in AM with negative modulation (sync tips at
/// full carrier, white at 12.5 %), double sideband ±1 MHz. Weak (it locks at ~17 dB): at twice the
/// level its sidebands set off the 433.92 MHz card's pulse detector all the time.
fn atv_70cm() -> Emitter {
    use sdr_ch_atv::{Standard, synth};
    emitter(434.25e6, 1.0, 0.025, || {
        let rate = 2e6;
        let card = synth::Image::pattern(synth::Pattern::Card("RUSTSDR"), 320, 240);
        let video = synth::composite(&card, Standard::S625, false, rate, 0.04);
        looped(Track::am(rate, video.iter().map(|v| (1.0 - 0.875 * v).max(0.0)).collect()))
    })
}

/// FT4 or FST4 `audio` Hz above the `dial` (USB): a CQ and its answer in consecutive slots, the
/// pair repeating; FST4W a beacon in every other slot.
fn wsjt(dial: f64, audio: f64, mode: ft8::Mode) -> Emitter {
    emitter(dial + audio, 60.0, 0.004, move || {
        let beacon = matches!(mode, ft8::Mode::Fst4w(_));
        let texts: &[&str] = if beacon { &["OZ1RST JO65 30"] } else { &["CQ OZ1RST JO65", "OZ1RST DL2ABC JO62"] };
        let bursts = texts
            .iter()
            .enumerate()
            .map(|(k, text)| {
                let bits = if beacon { ft8::message::pack_wspr(text) } else { ft8::pack(text) };
                let tones = mode.encode(&bits.expect("valid message"));
                let iq = ft8::modem::waveform(&tones, mode, 0.0, 1000.0);
                let amp = iq.iter().map(|x| x.norm()).collect();
                (mode.period_s() * k as f64 + mode.start_s(), Track { rate: 1000.0, freq: iq_to_freq(&iq, 1000.0), amp })
            })
            .collect();
        (2.0 * mode.period_s(), bursts)
    })
}

/// MSK144 meteor pings on the `dial` (USB, centre 1500 Hz): a CQ ping in one 15 s period, the
/// answer in the next.
fn msk144(dial: f64) -> Emitter {
    use ft8::msk144::{CENTRE_HZ, tones};
    emitter(dial + CENTRE_HZ, 1_300.0, 0.004, || {
        let rate = 12_000.0;
        let bursts = [("CQ OZ1RST JO65", 3.0, 0.5), ("OZ1RST DL2ABC JO62", 18.0, 0.7)]
            .iter()
            .map(|(text, at, secs)| {
                let t = tones(&ft8::pack(text).expect("valid message"));
                let freq = (0..(secs * rate) as usize).map(|i| if t[i / 6 % t.len()] == 1 { 500.0 } else { -500.0 }).collect();
                (*at, Track::fm(rate, freq))
            })
            .collect();
        (30.0, bursts)
    })
}

/// JT65 or JT9 1200 Hz above the `dial` (USB): a CQ and its answer in consecutive minutes.
fn jt(dial: f64, mode: jt::Mode) -> Emitter {
    emitter(dial + 1_200.0, 200.0, 0.004, move || {
        let bursts = ["CQ OZ1RST JO65", "OZ1RST DL2ABC JO62"]
            .iter()
            .enumerate()
            .map(|(k, text)| {
                let iq = jt::waveform(&mode.encode(&jt::pack(text)), mode, 0.0, 1000.0);
                let amp = iq.iter().map(|x| x.norm()).collect();
                (60.0 * k as f64 + mode.start_s(), Track { rate: 1000.0, freq: iq_to_freq(&iq, 1000.0), amp })
            })
            .collect();
        (120.0, bursts)
    })
}

/// The German weather service's RTTY on 10.1007 MHz: 50 Bd, 450 Hz shift.
fn dwd_rtty() -> Emitter {
    emitter(10.1007e6, 300.0, 0.01, || {
        let rate = 1_000.0;
        let text = "RYRYRY DEMO WEATHER REPORT\nGERMAN BIGHT: SW 5, LATER W 6. SEA 2 M. GOOD.\n";
        let t = Track::fm(rate, sdr_ch_fsk::synth::rtty(text, 50.0, 450.0, false, rate));
        (t.duration() + 4.0, vec![(0.0, t)])
    })
}

/// MF DSC on 2187.5 kHz (100 Bd, 170 Hz shift; USB dial 2185.8 kHz): a routine call and a distress
/// alert, every 30 s.
fn dsc_mf() -> Emitter {
    use sdr_ch_fsk::synth::{distress, dsc_bits, fsk, individual};
    emitter(2187.5e3, 200.0, 0.02, || {
        let rate = 2_000.0;
        let calls = [
            individual(219_876_540, 219_123_450, 100, 100, 72),
            distress(219_555_120, 107, 55.75, 12.75, 1200),
        ];
        every(60.0, 2.0, 30.0, |k| Track::fm(rate, fsk(&dsc_bits(&calls[k % 2], 200), 100.0, 170.0, rate)))
    })
}

/// A gas meter in wM-Bus mode S1 on 868.30 MHz, every 12 s (between the blind motor's bursts).
fn wmbus_s1() -> Emitter {
    use sdr_ch_packets::wmbus::synth as w;
    emitter(868.3e6, 60e3, 0.1, || {
        let rate = 400e3;
        // Volume 456.789 m³ (8-digit BCD, litres).
        let gas = w::frame("DEM", 16_180_339, 0x30, 0x03, 0, &[0x0C, 0x13, 0x89, 0x67, 0x45, 0x00]);
        (12.0, vec![(10.0, Track::fm(rate, w::freq(&w::s_chips(&gas, false), true, rate)))])
    })
}

/// A MeshCore repeater advert at `hz`, spreading factor `sf`, 62.5 kHz, every 30 s (between the
/// Meshtastic packets on the neighbouring 869.525 MHz).
fn meshcore(hz: f64, sf: u8) -> Emitter {
    emitter(hz, 40e3, 0.03, move || {
        let tx = Tx { sf, cr: 1, bw: 62.5e3, sync_word: sdr_ch_lora::SYNC_MESHCORE, preamble: 16, crc: true };
        let rate = 250e3;
        let pkt = sdr_ch_lora::meshcore::synth::advert("RustSDR demo", 55.6761, 12.5683);
        (30.0, vec![(8.0, Track::fm(rate, iq_to_freq(&tx.iq(&pkt, rate, 0.0, 0.0, 0.0, 300.0, 1), rate)))])
    })
}

/// A Robot 36 SSTV test card as FM (±3 kHz), as on 2 m and from the ISS.
fn fm_sstv() -> Track {
    use sdr_ch_sstv::synth::{freq, sstv, test_card};
    let m = sdr_ch_sstv::mode_by_name("Robot 36").expect("Robot 36 is a known mode");
    let rate = 16_000.0;
    let mut ph = 0.0f64;
    let audio = freq(&sstv(m, m.lines(), |x, y| test_card(x, y, m.width, m.height)), rate)
        .into_iter()
        .map(|f| {
            ph = (ph + f as f64 / rate).fract();
            3_000.0 * (TAU * ph).sin() as f32
        })
        .collect();
    Track::fm(rate, audio)
}

/// 145.500 MHz, the 2 m FM calling channel: an SSTV picture, then the DTMF and selective calls of
/// PMR446 channel 1 in the pause after it.
fn calling_2m() -> Emitter {
    emitter(145.5e6, 6e3, 0.08, || {
        let pic = fm_sstv();
        let d = pic.duration();
        let (_, calls) = (tone_calls().build)();
        let mut bursts = vec![(0.0, pic)];
        // They start 7.5 s into their own 12 s cycle: here 2.5 s after the picture.
        bursts.extend(calls.into_iter().map(|(t, tr)| (d + t - 5.0, tr)));
        (d + 8.0, bursts)
    })
}

/// SSTV from the space station on 145.800 MHz (FM).
fn iss_sstv() -> Emitter {
    emitter(145.8e6, 6e3, 0.08, || {
        let t = fm_sstv();
        (t.duration() + 15.0, vec![(0.0, t)])
    })
}

/// Zigbee at `hz`: a switch reporting on/off, then a network-encrypted frame, every 4 s (clear of
/// the Remote ID adverts on 2480 MHz, which go out on the whole and half second).
fn zigbee(hz: f64) -> Emitter {
    use sdr_ch_packets::zigbee::synth::{oqpsk, ppdu_chips, zigbee_data};
    emitter(hz, 1.2e6, 0.1, || {
        let rate = 4e6;
        let burst = |src, secure, cluster| {
            let iq = oqpsk(&ppdu_chips(&zigbee_data(0x1A62, src, 0x0000, secure, cluster)), rate, 0.0);
            Track { rate, freq: iq_to_freq(&iq, rate), amp: iq.iter().map(|c| c.norm()).collect() }
        };
        (4.0, vec![(0.25, burst(0x0001, false, 0x0006)), (2.25, burst(0x0002, true, 0x0402))])
    })
}

/// The complex-baseband copies and new kinds, to go with [`super::iq_all`]. Each copy synthesises
/// its own signal (tens of milliseconds) and drops it again when out of view.
pub fn iq_all() -> Vec<IqEmitter> {
    let mut v: Vec<IqEmitter> = DAB_BLOCKS.map(|hz| IqEmitter { hz, ..dab_ensemble() }).into();
    v.extend([5.79e6, 6.005e6, 9.67e6, 15.11e6].map(|hz| IqEmitter { hz, ..drm_station() }));
    v.extend([1537.10e6, 1541.45e6].map(|hz| IqEmitter { hz, ..stdc_egc() }));
    v.push(glonass());
    v.push(beidou());
    v.push(zigbee_868());
    v
}

/// Band III DAB blocks other than 5A (the scene's own), for the ensemble's copies. The N blocks
/// (10N, 11N, 12N) overlap the A blocks by 160 kHz; the demo's ensembles sit on the A blocks.
const DAB_BLOCKS: [f64; 37] = [
    176.640e6, 178.352e6, 180.064e6, 181.936e6, 183.648e6, 185.360e6, 187.072e6, 188.928e6, 190.640e6, 192.352e6,
    194.064e6, 195.936e6, 197.648e6, 199.360e6, 201.072e6, 202.928e6, 204.640e6, 206.352e6, 208.064e6, 209.936e6,
    211.648e6, 213.360e6, 215.072e6, 216.928e6, 218.640e6, 220.352e6, 222.064e6, 223.936e6, 225.648e6, 227.360e6,
    229.072e6, 230.784e6, 232.496e6, 234.208e6, 235.776e6, 237.488e6, 239.200e6,
];

/// BeiDou B1I on 1561.098 MHz: three MEO satellites (PRN 11, 23 and 34), each at its own code
/// phase and Doppler, a constant D1 bit under the Neumann-Hoffman code; 20 ms loop.
fn beidou() -> IqEmitter {
    IqEmitter {
        hz: sdr_ch_gnss::beidou::B1I_HZ,
        half_bw: 2e6,
        level: 0.06,
        build: || {
            let fs = 4e6;
            let mut iq = vec![Complex32::default(); (fs * 0.02) as usize];
            for (prn, delay, doppler) in [(11u8, 1777usize, -1300.0), (23, 640, 2100.0), (34, 3100, 400.0)] {
                let s = sdr_ch_gnss::synth::beidou(prn, fs, delay, doppler, &[0], 0.0, 1);
                iq.iter_mut().zip(s).for_each(|(v, w)| *v += w);
            }
            (fs, iq)
        },
        built: None,
        phase: 0,
    }
}

/// GLONASS L1OF around 1602 MHz: three satellites on FDMA channels −2, +1 and +3 (inside a
/// 4 MS/s capture), each at its own code phase and Doppler, with the 100 Hz meander; 20 ms loop.
fn glonass() -> IqEmitter {
    IqEmitter {
        hz: sdr_ch_gnss::glonass::BASE_HZ,
        half_bw: 2e6,
        level: 0.06,
        build: || {
            let fs = 4e6;
            let mut iq = vec![Complex32::default(); (fs * 0.02) as usize];
            for (k, delay, doppler) in [(-2i8, 1234usize, 1500.0), (1, 610, -700.0), (3, 2900, -2200.0)] {
                let s = sdr_ch_gnss::synth::glonass(k, fs, delay, doppler, &[1, -1], 0.0, 1);
                iq.iter_mut().zip(s).for_each(|(v, w)| *v += w);
            }
            (fs, iq)
        },
        built: None,
        phase: 0,
    }
}
