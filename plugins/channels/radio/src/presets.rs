//! Well-known channels and bands, from public band plans (ETSI/CEPT, ITU RR Appendix 18,
//! ICAO 8.33 kHz channel naming, IARU Region 1, the Danish SINE network).

use crate::Mode;

#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub group: String,
    pub name: String,
    pub hz: f64,
    pub mode: Mode,
    pub bandwidth_hz: f64,
    /// Shown under the name; says when a channel is digital/encrypted and cannot be listened to.
    pub note: String,
    /// A range of channels: (last frequency, step), both Hz; `hz` is the first. See [`expand`].
    pub range: Option<(f64, f64)>,
    pub squelch_db: Option<f32>,
    /// Decoder to start with this channel (a Decode tab id, e.g. "pager").
    pub decoder: Option<String>,
    /// The user's own words for it, drawn with it on the spectrum.
    pub tags: Vec<String>,
    /// Its colour on the spectrum, "#rrggbb".
    pub colour: Option<String>,
    /// From the user's own lists (not a built-in channel).
    pub saved: bool,
}

/// "#rrggbb" (or "rrggbb") as red, green and blue.
pub fn parse_colour(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(h, 16).ok().filter(|_| h.len() == 6)?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn p(
    group: &'static str,
    name: impl Into<String>,
    mhz: f64,
    mode: Mode,
    bw: f64,
    note: &'static str,
) -> Preset {
    Preset {
        group: group.into(),
        name: name.into(),
        hz: (mhz * 1e6).round(),
        mode,
        bandwidth_hz: bw,
        note: note.into(),
        range: None,
        squelch_db: None,
        decoder: None,
        tags: Vec::new(),
        colour: None,
        saved: false,
    }
}

pub const GROUPS: &[&str] = &[
    "Favourites",
    "Airband",
    "Marine VHF",
    "PMR446",
    "FRS",
    "LPD433",
    "ISM & sensors",
    "LoRa mesh",
    "TETRA",
    "Amateur",
    "HF digital",
    "Shortwave utility",
    "CB",
    "Satellites",
    "Radio astronomy",
    "Broadcast",
];

/// Band III DAB blocks (EN 300 401 annex B): name and centre frequency in MHz.
pub const DAB_BLOCKS: [(&str, f64); 41] = [
    ("5A", 174.928),
    ("5B", 176.640),
    ("5C", 178.352),
    ("5D", 180.064),
    ("6A", 181.936),
    ("6B", 183.648),
    ("6C", 185.360),
    ("6D", 187.072),
    ("7A", 188.928),
    ("7B", 190.640),
    ("7C", 192.352),
    ("7D", 194.064),
    ("8A", 195.936),
    ("8B", 197.648),
    ("8C", 199.360),
    ("8D", 201.072),
    ("9A", 202.928),
    ("9B", 204.640),
    ("9C", 206.352),
    ("9D", 208.064),
    ("10A", 209.936),
    ("10N", 210.096),
    ("10B", 211.648),
    ("10C", 213.360),
    ("10D", 215.072),
    ("11A", 216.928),
    ("11N", 217.088),
    ("11B", 218.640),
    ("11C", 220.352),
    ("11D", 222.064),
    ("12A", 223.936),
    ("12N", 224.096),
    ("12B", 225.648),
    ("12C", 227.360),
    ("12D", 229.072),
    ("13A", 230.784),
    ("13B", 232.496),
    ("13C", 234.208),
    ("13D", 235.776),
    ("13E", 237.488),
    ("13F", 239.200),
];

/// Every preset, grouped (order of [`GROUPS`]).
pub fn all() -> Vec<Preset> {
    use Mode::*;
    let mut v = vec![
        p(
            "Favourites",
            "Air emergency (guard)",
            121.5,
            Am,
            8_000.0,
            "International aeronautical distress",
        ),
        p(
            "Favourites",
            "Marine ch 16 (distress, calling)",
            156.8,
            Nfm,
            12_500.0,
            "",
        ),
        p(
            "Favourites",
            "PMR446 ch 1",
            446.006_25,
            Nfm,
            12_500.0,
            "Licence-free walkie-talkies",
        ),
        p(
            "Favourites",
            "433.92 MHz remotes & sensors",
            433.92,
            Am,
            200_000.0,
            "Car keys, weather stations, doorbells: Decode › 433 / 868 MHz devices",
        ),
        p(
            "Favourites",
            "ADS-B aircraft 1090 MHz",
            1090.0,
            Am,
            2_000_000.0,
            "Open the ADS-B decoder to see aircraft on the map",
        ),
        p(
            "Favourites",
            "2 m FM calling",
            145.5,
            Nfm,
            12_500.0,
            "IARU Region 1",
        ),
    ];

    // Airband 118–136.975 MHz, AM. ICAO channel names: in each 25 kHz block B, ".x00/.x25/.x50/.x75"
    // are 25 kHz channels at B; the next three names are 8.33 kHz channels at B, B+8.33, B+16.67 kHz.
    v.push(p(
        "Airband",
        "121.500  Emergency (guard)",
        121.5,
        Am,
        8_000.0,
        "International distress",
    ));
    v.push(p(
        "Airband",
        "123.450  Air-to-air",
        123.45,
        Am,
        8_000.0,
        "Pilot chat frequency (Europe/Atlantic)",
    ));
    v.push(p(
        "Airband",
        "243.000  Military guard",
        243.0,
        Am,
        8_000.0,
        "UHF military distress",
    ));
    for block in 0..760u32 {
        let khz = 118_000 + block * 25;
        let mhz = khz as f64 / 1000.0;
        v.push(p(
            "Airband",
            format!("{mhz:.3}  (25 kHz)"),
            mhz,
            Am,
            8_000.0,
            "",
        ));
        for (k, step) in [5, 10, 15].into_iter().enumerate() {
            let name = (khz + step) as f64 / 1000.0;
            v.push(p(
                "Airband",
                format!("{name:.3}  (8.33 kHz)"),
                mhz + k as f64 * 0.025 / 3.0,
                Am,
                6_000.0,
                "",
            ));
        }
    }

    // Marine VHF (ITU RR Appendix 18). Ship frequency: ch 1–28 = 156.050 + 50 kHz steps, ch 60–88 = 156.025 + 50 kHz steps.
    // Duplex channels are listened to on the coast-station frequency (+4.6 MHz).
    let simplex = [
        6, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 67, 68, 69, 70, 71, 72, 73, 74, 77,
    ];
    let marine_note = |ch: u32| match ch {
        16 => "Distress, safety and calling",
        70 => "DSC (digital selective calling), data only",
        13 => "Bridge-to-bridge navigation safety",
        6 => "Inter-ship safety, SAR",
        9 => "Calling / marinas",
        12 | 14 => "Port operations",
        _ => "",
    };
    for ch in (1..=28).chain(60..=88) {
        let ship = if ch <= 28 {
            156.05 + (ch - 1) as f64 * 0.05
        } else {
            156.025 + (ch - 60) as f64 * 0.05
        };
        let (mhz, kind) = if simplex.contains(&ch) {
            (ship, "")
        } else {
            (ship + 4.6, " (coast)")
        };
        v.push(p(
            "Marine VHF",
            format!("Marine ch {ch}{kind}"),
            mhz,
            Nfm,
            12_500.0,
            marine_note(ch),
        ));
    }
    v.push(p(
        "Marine VHF",
        "AIS 1 (ch 87B)",
        161.975,
        Nfm,
        25_000.0,
        "Ship positions: Decode › Ships (AIS)",
    ));
    v.push(p(
        "Marine VHF",
        "AIS 2 (ch 88B)",
        162.025,
        Nfm,
        25_000.0,
        "Ship positions: Decode › Ships (AIS)",
    ));

    // PMR446: 16 analog channels at 12.5 kHz; dPMR446/DMR446 32 digital channels at 6.25 kHz.
    for ch in 1..=16 {
        v.push(p(
            "PMR446",
            format!("PMR ch {ch}"),
            446.006_25 + (ch - 1) as f64 * 0.0125,
            Nfm,
            12_500.0,
            "",
        ));
    }
    for ch in 1..=32 {
        v.push(p(
            "PMR446",
            format!("dPMR/DMR446 ch {ch}"),
            446.003_125 + (ch - 1) as f64 * 0.006_25,
            Nfm,
            6_250.0,
            "Digital voice: Decode › Digital voice and speech (calls, IDs and decoded speech)",
        ));
    }

    // FRS (US/Canada licence-free, 22 channels at 12.5 kHz): ch 1–7 at 462.5625 MHz up in 25 kHz
    // steps, ch 8–14 at 467.5625 MHz (shared with GMRS, low power), ch 15–22 at 462.550 MHz.
    for ch in 1..=22u32 {
        let mhz = match ch {
            1..=7 => 462.5625 + (ch - 1) as f64 * 0.025,
            8..=14 => 467.5625 + (ch - 8) as f64 * 0.025,
            _ => 462.550 + (ch - 15) as f64 * 0.025,
        };
        v.push(p(
            "FRS",
            format!("FRS ch {ch}"),
            mhz,
            Nfm,
            12_500.0,
            "Licence-free walkie-talkies (US/Canada); shared with GMRS",
        ));
    }

    // LPD433: 69 channels, 25 kHz raster.
    for ch in 1..=69 {
        v.push(p(
            "LPD433",
            format!("LPD ch {ch}"),
            433.075 + (ch - 1) as f64 * 0.025,
            Nfm,
            12_500.0,
            "",
        ));
    }

    v.extend([
        p(
            "ISM & sensors",
            "433.92 MHz remotes & sensors",
            433.92,
            Am,
            200_000.0,
            "OOK/FSK bursts: Decode › 433 / 868 MHz devices",
        ),
        p(
            "ISM & sensors",
            "315 MHz remotes (US)",
            315.0,
            Am,
            200_000.0,
            "",
        ),
        p(
            "ISM & sensors",
            "868.3 MHz SRD sensors / X2D",
            868.3,
            Nfm,
            200_000.0,
            "Heating, alarms, weather: Decode › 433 / 868 MHz devices",
        ),
        p(
            "ISM & sensors",
            "868.95 MHz SRD (Wireless M-Bus)",
            868.95,
            Nfm,
            200_000.0,
            "Utility meters (decoder: Decode tab, Utility meters)",
        ),
        p(
            "ISM & sensors",
            "869.525 MHz SRD high power",
            869.525,
            Nfm,
            250_000.0,
            "Alarms, LoRa",
        ),
        p(
            "ISM & sensors",
            "2.4 GHz BLE adv. ch 37",
            2402.0,
            Nfm,
            2_000_000.0,
            "HackRF only (decoder: Decode tab, Bluetooth LE adverts)",
        ),
        p(
            "ISM & sensors",
            "2.4 GHz BLE adv. ch 38",
            2426.0,
            Nfm,
            2_000_000.0,
            "HackRF only (decoder: Decode tab, Bluetooth LE adverts)",
        ),
        p(
            "ISM & sensors",
            "2.4 GHz BLE adv. ch 39",
            2480.0,
            Nfm,
            2_000_000.0,
            "HackRF only (decoder: Decode tab, Bluetooth LE adverts)",
        ),
        p(
            "ISM & sensors",
            "2.4 GHz Wi-Fi ch 1",
            2412.0,
            Nfm,
            20_000_000.0,
            "HackRF only (decoder: Decode tab, Wi-Fi beacons)",
        ),
        p(
            "ISM & sensors",
            "2.4 GHz Wi-Fi ch 6",
            2437.0,
            Nfm,
            20_000_000.0,
            "HackRF only (decoder: Decode tab, Wi-Fi beacons)",
        ),
        p(
            "ISM & sensors",
            "2.4 GHz Wi-Fi ch 11",
            2462.0,
            Nfm,
            20_000_000.0,
            "HackRF only (decoder: Decode tab, Wi-Fi beacons)",
        ),
    ]);

    // LoRa mesh networks: default frequencies of the common presets (communities sometimes pick others).
    let lora = "LoRa chirps: Decode › LoRa · Meshtastic · MeshCore";
    v.extend([
        p(
            "LoRa mesh",
            "Meshtastic EU_868 LongFast (default)",
            869.525,
            Nfm,
            250_000.0,
            "SF11 · 250 kHz · EU 868 default slot",
        ),
        p(
            "LoRa mesh",
            "Meshtastic EU_433 LongFast",
            433.875,
            Nfm,
            250_000.0,
            "SF11 · 250 kHz",
        ),
        p(
            "LoRa mesh",
            "Meshtastic US LongFast (default)",
            906.875,
            Nfm,
            250_000.0,
            "SF11 · 250 kHz · US 915 default slot",
        ),
        p(
            "LoRa mesh",
            "MeshCore EU/UK narrow (default)",
            869.618,
            Nfm,
            62_500.0,
            "SF8 · 62.5 kHz",
        ),
        p(
            "LoRa mesh",
            "MeshCore US",
            910.525,
            Nfm,
            62_500.0,
            "SF7 · 62.5 kHz",
        ),
        p(
            "LoRa mesh",
            "LoRaWAN EU868 ch 1",
            868.1,
            Nfm,
            125_000.0,
            lora,
        ),
        p(
            "LoRa mesh",
            "LoRaWAN EU868 ch 2",
            868.3,
            Nfm,
            125_000.0,
            lora,
        ),
        p(
            "LoRa mesh",
            "LoRaWAN EU868 ch 3",
            868.5,
            Nfm,
            125_000.0,
            lora,
        ),
    ]);

    // TETRA is digital and the emergency networks are encrypted: these show where they are, not what they say.
    let tetra = "TETRA, digital and encrypted: visible in the waterfall, not listenable";
    v.extend([
        p(
            "TETRA",
            "SINE (DK emergency services) downlink",
            392.5,
            Nfm,
            5_000_000.0,
            tetra,
        ),
        p(
            "TETRA",
            "SINE (DK emergency services) uplink",
            382.5,
            Nfm,
            5_000_000.0,
            tetra,
        ),
        p(
            "TETRA",
            "Civil TETRA 410–430 MHz",
            420.0,
            Nfm,
            20_000_000.0,
            "TETRA, digital: business and utilities",
        ),
        p(
            "TETRA",
            "Civil TETRA 450–470 MHz",
            460.0,
            Nfm,
            20_000_000.0,
            "TETRA, digital: business and transport",
        ),
    ]);
    for k in 0..200 {
        let mhz = 390.0125 + k as f64 * 0.025;
        v.push(p(
            "TETRA",
            format!("SINE carrier {mhz:.4}"),
            mhz,
            Nfm,
            25_000.0,
            tetra,
        ));
    }

    v.extend([
        p(
            "Amateur",
            "2 m FM calling",
            145.5,
            Nfm,
            12_500.0,
            "IARU Region 1",
        ),
        p("Amateur", "2 m SSB calling", 144.3, Usb, 2_800.0, ""),
        p(
            "Amateur",
            "2 m APRS (Europe)",
            144.8,
            Nfm,
            12_500.0,
            "1200 baud packet: Decode › APRS",
        ),
        p(
            "Amateur",
            "70 cm FM calling",
            433.5,
            Nfm,
            12_500.0,
            "IARU Region 1",
        ),
        p("Amateur", "70 cm SSB calling", 432.2, Usb, 2_800.0, ""),
        p("Amateur", "6 m SSB calling", 50.15, Usb, 2_800.0, ""),
        p("Amateur", "10 m FM calling", 29.6, Nfm, 10_000.0, ""),
    ]);
    for (band, mhz) in [
        ("80 m", 3.578),
        ("40 m", 7.078),
        ("30 m", 10.13),
        ("20 m", 14.078),
        ("17 m", 18.104),
        ("15 m", 21.078),
        ("12 m", 24.922),
        ("10 m", 28.078),
    ] {
        v.push(p(
            "HF digital",
            format!("JS8 {band}"),
            mhz,
            Usb,
            2_800.0,
            "JS8Call (dial frequency, USB)",
        ));
    }
    for (band, mhz) in [
        ("80 m", 3.573),
        ("40 m", 7.074),
        ("30 m", 10.136),
        ("20 m", 14.074),
        ("17 m", 18.1),
        ("15 m", 21.074),
        ("10 m", 28.074),
        ("6 m", 50.313),
    ] {
        v.push(p(
            "HF digital",
            format!("FT8 {band}"),
            mhz,
            Usb,
            2_800.0,
            "Dial frequency, USB: Decode › FT8 / FT4",
        ));
    }

    // CEPT CB, 40 channels FM. Channels 23–25 are out of order (historic).
    const CB: [f64; 40] = [
        26.965, 26.975, 26.985, 27.005, 27.015, 27.025, 27.035, 27.055, 27.065, 27.075, 27.085,
        27.105, 27.115, 27.125, 27.135, 27.155, 27.165, 27.175, 27.185, 27.205, 27.215, 27.225,
        27.255, 27.235, 27.245, 27.265, 27.275, 27.285, 27.295, 27.305, 27.315, 27.325, 27.335,
        27.345, 27.355, 27.365, 27.375, 27.385, 27.395, 27.405,
    ];
    for (i, mhz) in CB.iter().enumerate() {
        v.push(p(
            "CB",
            format!("CB ch {}", i + 1),
            *mhz,
            Nfm,
            10_000.0,
            if i == 8 { "Emergency" } else { "" },
        ));
    }

    v.extend([
        p(
            "Satellites",
            "ISS voice downlink",
            145.8,
            Nfm,
            12_500.0,
            "When the station is overhead",
        ),
        p(
            "Satellites",
            "ISS APRS digipeater",
            145.825,
            Nfm,
            12_500.0,
            "",
        ),
        p(
            "Satellites",
            "NOAA 15 APT",
            137.62,
            Nfm,
            40_000.0,
            "Weather images: Decode › Weather satellite pictures",
        ),
        p(
            "Satellites",
            "NOAA 18 APT",
            137.9125,
            Nfm,
            40_000.0,
            "Weather images: Decode › Weather satellite pictures",
        ),
        p(
            "Satellites",
            "NOAA 19 APT",
            137.1,
            Nfm,
            40_000.0,
            "Weather images: Decode › Weather satellite pictures",
        ),
        p(
            "Satellites",
            "Meteor-M LRPT",
            137.9,
            Wfm,
            150_000.0,
            "Digital weather images: Decode › Weather satellite pictures",
        ),
    ]);

    v.extend([
        p(
            "Radio astronomy",
            "Hydrogen line (21 cm)",
            1_420.405_751,
            Usb,
            10_000.0,
            "Hydrogen gas in the Milky Way: Decode › Radio astronomy has the spectrometer. Needs a dish or horn and a low-noise amplifier",
        ),
        p(
            "Radio astronomy",
            "Radio JOVE (Jupiter, the Sun)",
            20.1,
            Am,
            10_000.0,
            "Jupiter's and the Sun's radio bursts on a quiet channel. A 20 MHz dipole; watch them in Decode › Radio astronomy",
        ),
        p(
            "Radio astronomy",
            "VLF sferics and whistlers",
            0.000_3,
            Usb,
            11_000.0,
            "Lightning clicks and whistlers at 0.3–11 kHz. Needs a radio that tunes down to VLF (or an up-converter) and a site far from mains wiring",
        ),
    ]);

    v.extend([
        p(
            "Broadcast",
            "FM broadcast band",
            98.0,
            Wfm,
            200_000.0,
            "87.5–108 MHz",
        ),
        p(
            "Broadcast",
            "DR P1 Copenhagen (FM)",
            90.8,
            Wfm,
            200_000.0,
            "",
        ),
        p(
            "Broadcast",
            "Medium wave",
            1.0,
            Am,
            10_000.0,
            "Needs direct sampling on the RTL-SDR",
        ),
        p(
            "Broadcast",
            "49 m shortwave",
            6.0,
            Am,
            10_000.0,
            "Needs direct sampling on the RTL-SDR",
        ),
        p(
            "Shortwave utility",
            "The Buzzer (UVB-76)",
            4.625,
            Usb,
            2_800.0,
            "Russian shortwave marker: a buzz around the clock, now and then a voice reading code words. Best at night in Europe. Needs direct sampling on the RTL-SDR",
        ),
    ]);
    v.extend(DAB_BLOCKS.iter().map(|&(name, mhz)| {
        p(
            "Broadcast",
            format!("DAB block {name}"),
            mhz,
            Wfm,
            1_536_000.0,
            "Digital radio multiplex: play it with the DAB decoder (Decode tab)",
        )
    }));
    v
}

/// Presets matching every word of `query` (in the name, group, note or frequency in MHz).
pub fn search<'a>(presets: &'a [Preset], group: Option<&str>, query: &str) -> Vec<&'a Preset> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    presets
        .iter()
        .filter(|p| group.is_none_or(|g| p.group == g))
        .filter(|p| {
            let hay = format!("{} {} {} {:.4}", p.name, p.group, p.note, p.hz / 1e6).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

/// One line of a channel list file (JSON Lines: one JSON object per line).
/// `{"group":"Airband","name":"Copenhagen Tower","mhz":118.105,"mode":"AM","bandwidth_hz":8000,"note":"…"}`
/// `mode` and `bandwidth_hz` are optional (default NFM and the mode's usual width). A line with the same
/// group and name as a built-in channel replaces it; add `"hide":true` to remove it from the list.
/// A range is `{"group":…,"name":…,"mhz":118.0,"to_mhz":137.0,"step_khz":25}` (`from_mhz` also works).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub group: String,
    pub name: String,
    #[serde(alias = "from_mhz")]
    pub mhz: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_mhz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_khz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub squelch_db: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoder: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// "#rrggbb", its colour on the spectrum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide: bool,
}

/// Most frequencies one range may expand to, so a typo cannot ask for millions.
pub const MAX_RANGE_STEPS: usize = 100_000;

/// Where user channel lists live. Adapters: files in the config folder (desktop), nothing (web, for now).
pub trait ChannelStore {
    /// Every list as (file name, contents).
    fn lists(&self) -> Vec<(String, String)>;
    fn save(&self, name: &str, contents: &str) -> Result<(), String>;
}

pub fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Wfm => "WFM",
        Mode::Nfm => "NFM",
        Mode::Am => "AM",
        Mode::Dsb => "DSB",
        Mode::Usb => "USB",
        Mode::Lsb => "LSB",
        Mode::Cw => "CW",
    }
}

fn parse_mode(s: &str) -> Option<Mode> {
    Mode::ALL
        .into_iter()
        .find(|m| mode_name(*m).eq_ignore_ascii_case(s.trim()))
}

/// Channels as JSON Lines, ready to save and edit.
pub fn to_jsonl(presets: &[Preset]) -> String {
    presets
        .iter()
        .map(|p| serde_json::to_string(&entry(p)).expect("entry serialises") + "\n")
        .collect()
}

/// A channel as one line of a list file.
pub fn entry(p: &Preset) -> Entry {
    Entry {
        group: p.group.clone(),
        name: p.name.clone(),
        mhz: p.hz / 1e6,
        to_mhz: p.range.map(|(to, _)| to / 1e6),
        step_khz: p.range.map(|(_, step)| step / 1e3),
        mode: Some(mode_name(p.mode).into()),
        bandwidth_hz: Some(p.bandwidth_hz),
        note: p.note.clone(),
        squelch_db: p.squelch_db,
        decoder: p.decoder.clone(),
        tags: p.tags.clone(),
        colour: p.colour.clone(),
        hide: false,
    }
}

/// Why an entry cannot be used, if it cannot.
fn check(e: &Entry) -> Result<(), String> {
    if !(e.mhz.is_finite() && e.mhz > 0.0) {
        return Err("mhz must be a positive number".into());
    }
    if let Some(m) = e.mode.as_deref().filter(|m| parse_mode(m).is_none()) {
        return Err(format!(
            "unknown mode {m:?} (use WFM, NFM, AM, DSB, USB, LSB or CW)"
        ));
    }
    if e.colour.as_deref().is_some_and(|c| parse_colour(c).is_none()) {
        return Err("colour must be like \"#ff8800\"".into());
    }
    if e.squelch_db.is_some_and(|s| !s.is_finite())
        || e.bandwidth_hz.is_some_and(|b| !(b.is_finite() && b > 0.0))
    {
        return Err("squelch_db and bandwidth_hz must be numbers".into());
    }
    match (e.to_mhz, e.step_khz) {
        (None, None) => Ok(()),
        (Some(to), Some(step))
            if to.is_finite() && to > e.mhz && step.is_finite() && step > 0.0 =>
        {
            if (to - e.mhz) * 1e3 / step > MAX_RANGE_STEPS as f64 {
                Err(format!("a range may have at most {MAX_RANGE_STEPS} steps"))
            } else {
                Ok(())
            }
        }
        _ => Err("a range needs to_mhz above mhz and a positive step_khz".into()),
    }
}

/// Every frequency (Hz) a channel stands for: one, or each step of a range including both ends.
pub fn expand(p: &Preset) -> Vec<f64> {
    let step = p.range.map_or(0.0, |r| r.1);
    (0..count(p)).map(|i| (p.hz + i as f64 * step).round()).collect()
}

/// How many frequencies [`expand`] gives, without listing them.
pub fn count(p: &Preset) -> usize {
    let Some((to, step)) = p.range else { return 1 };
    // A hair of slack so 118.000–137.000 in 25 kHz steps includes 137.000 despite rounding.
    (((to - p.hz) / step + 1e-6).floor() as usize).min(MAX_RANGE_STEPS) + 1
}

/// Puts `entry` on the line of the list that has the same group and name (or at the end), or removes
/// that line when `entry` is `None`. Every other line, notes included, stays as it was.
pub fn edit_jsonl(text: &str, group: &str, name: &str, entry: Option<&Entry>) -> String {
    let mut out = String::new();
    let mut put = entry.map(|e| serde_json::to_string(e).expect("entry serialises"));
    for line in text.lines() {
        let same = serde_json::from_str::<Entry>(line.trim())
            .is_ok_and(|e| e.group == group && e.name == name);
        if !same {
            out.push_str(line);
            out.push('\n');
        } else if let Some(p) = put.take() {
            out.push_str(&p);
            out.push('\n');
        }
    }
    if let Some(p) = put {
        out.push_str(&p);
        out.push('\n');
    }
    out
}

/// Reads a channel list; bad lines are reported as "line N: why" and skipped. Blank lines and lines
/// starting with `//` or `#` are ignored, so files can carry notes.
pub fn parse_jsonl(text: &str) -> (Vec<Entry>, Vec<String>) {
    let (mut ok, mut bad) = (Vec::new(), Vec::new());
    for (n, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') {
            continue;
        }
        match serde_json::from_str::<Entry>(t)
            .map_err(|e| e.to_string())
            .and_then(|e| check(&e).map(|_| e))
        {
            Ok(e) => ok.push(e),
            Err(err) => bad.push(format!("line {}: {err}", n + 1)),
        }
    }
    (ok, bad)
}

/// Built-in channels with the user's lines applied in order: same group+name replaces, `hide` removes,
/// anything else is added.
pub fn merge(presets: Vec<Preset>, entries: &[Entry]) -> Vec<Preset> {
    // Each group+name's places in the list, first first: a lookup per line instead of a scan
    // (lists run to thousands of lines). Removed places stay as None until the end.
    let mut at: std::collections::HashMap<(String, String), Vec<usize>> = std::collections::HashMap::new();
    for (i, p) in presets.iter().enumerate() {
        at.entry((p.group.clone(), p.name.clone())).or_default().push(i);
    }
    let mut presets: Vec<Option<Preset>> = presets.into_iter().map(Some).collect();
    for e in entries {
        let key = (e.group.clone(), e.name.clone());
        let first = at.get(&key).and_then(|v| v.first().copied());
        if e.hide {
            if let Some(i) = first {
                presets[i] = None;
                at.get_mut(&key).map(|v| v.remove(0));
            }
            continue;
        }
        let mode = e.mode.as_deref().and_then(parse_mode).unwrap_or(Mode::Nfm);
        let p = Preset {
            group: e.group.clone(),
            name: e.name.clone(),
            hz: (e.mhz * 1e6).round(),
            mode,
            bandwidth_hz: e.bandwidth_hz.unwrap_or(mode.default_bandwidth()),
            note: e.note.clone(),
            range: e
                .to_mhz
                .zip(e.step_khz)
                .map(|(to, step)| ((to * 1e6).round(), step * 1e3)),
            squelch_db: e.squelch_db,
            decoder: e.decoder.clone(),
            tags: e.tags.clone(),
            colour: e.colour.clone(),
            saved: true,
        };
        match first {
            Some(i) => presets[i] = Some(p),
            None => {
                at.entry(key).or_default().push(presets.len());
                presets.push(Some(p));
            }
        }
    }
    presets.into_iter().flatten().collect()
}

/// Built-in channels plus every list in the store. Returns the problems found, prefixed by file name.
pub fn load(store: &dyn ChannelStore) -> (Vec<Preset>, Vec<String>) {
    let mut entries = Vec::new();
    let mut problems = Vec::new();
    for (file, text) in store.lists() {
        let (ok, bad) = parse_jsonl(&text);
        entries.extend(ok);
        problems.extend(bad.into_iter().map(|b| format!("{file}, {b}")));
    }
    (merge(all(), &entries), problems)
}

/// Groups in display order: the built-in ones, then any new ones from user lists.
pub fn groups(presets: &[Preset]) -> Vec<String> {
    let mut g: Vec<String> = GROUPS.iter().map(|s| s.to_string()).collect();
    for p in presets {
        if !g.contains(&p.group) {
            g.push(p.group.clone());
        }
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(name: &str) -> Preset {
        all()
            .into_iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("{name}"))
    }

    #[test]
    fn band_plan_spot_checks() {
        assert_eq!(find("Marine ch 16").hz, 156_800_000.0);
        assert_eq!(find("Marine ch 70").hz, 156_525_000.0);
        assert_eq!(find("Marine ch 26 (coast)").hz, 161_900_000.0);
        assert_eq!(find("PMR ch 8").hz, 446_093_750.0);
        // FRS: ch 1 (462.5625), ch 8 (467.5625, the 467 band), ch 22 (462.725). 22 channels in all.
        assert_eq!(find("FRS ch 1").hz, 462_562_500.0);
        assert_eq!(find("FRS ch 8").hz, 467_562_500.0);
        assert_eq!(find("FRS ch 22").hz, 462_725_000.0);
        assert_eq!(all().iter().filter(|p| p.group == "FRS").count(), 22);
        assert_eq!(find("LPD ch 69").hz, 434_775_000.0);
        assert_eq!(find("CB ch 23").hz, 27_255_000.0);
        assert_eq!(find("Hydrogen line (21 cm)").hz, 1_420_405_751.0);
        assert_eq!(find("VLF sferics and whistlers").hz, 300.0);
        // ICAO 8.33 naming: "118.105" is the 8.33 kHz channel at 118.100 MHz, "118.110" at 118.10833.
        assert_eq!(find("118.105  (8.33 kHz)").hz, 118_100_000.0);
        assert_eq!(find("118.110  (8.33 kHz)").hz, 118_108_333.0);
        assert_eq!(find("136.990  (8.33 kHz)").hz, 136_991_667.0);
        assert!(all().iter().all(|p| GROUPS.contains(&p.group.as_str())));
    }

    #[test]
    fn search_by_words_and_frequency() {
        let all = all();
        assert_eq!(
            search(&all, None, "marine 16")[0].name,
            "Marine ch 16 (distress, calling)"
        );
        assert!(
            search(&all, Some("Airband"), "121.5")
                .iter()
                .any(|p| p.name.starts_with("121.500"))
        );
        assert!(search(&all, None, "sine").len() > 100);
    }

    #[test]
    fn jsonl_round_trip_and_user_overrides() {
        let std = all();
        let (back, bad) = parse_jsonl(&to_jsonl(&std));
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(
            merge(Vec::new(), &back),
            std.iter().cloned().map(|p| Preset { saved: true, ..p }).collect::<Vec<_>>(),
            "exported list reads back identically, as the user's own"
        );
        assert!(std.iter().all(|p| !p.saved));

        let user = r#"
// my channels
{"group":"Airband","name":"Copenhagen Tower","mhz":118.105,"mode":"am","bandwidth_hz":8000}
{"group":"Favourites","name":"Marine ch 16 (distress, calling)","mhz":156.8,"note":"edited"}
{"group":"PMR446","name":"PMR ch 1","mhz":446.00625,"hide":true}
{"group":"Mine","name":"Repeater","mhz":145.6}
{"group":"Bad","name":"x","mhz":-1}
{"group":"Bad","name":"y","mhz":1,"mode":"FT8"}
not json
"#;
        let (entries, bad) = parse_jsonl(user);
        assert_eq!(entries.len(), 4);
        assert_eq!(bad.len(), 3, "{bad:?}");
        assert!(bad[0].starts_with("line 7:"), "{bad:?}");
        let merged = merge(all(), &entries);
        let find = |n: &str| merged.iter().find(|p| p.name == n);
        assert_eq!(find("Copenhagen Tower").unwrap().mode, Mode::Am);
        assert_eq!(
            find("Marine ch 16 (distress, calling)").unwrap().note,
            "edited"
        );
        assert!(find("PMR ch 1").is_none());
        let r = find("Repeater").unwrap();
        assert_eq!(
            (r.mode, r.bandwidth_hz, r.hz),
            (Mode::Nfm, 12_500.0, 145_600_000.0)
        );
        assert_eq!(groups(&merged).last().map(String::as_str), Some("Mine"));
        assert_eq!(merged.len(), std.len() + 1);
    }

    #[test]
    fn ranges_and_receiver_settings_round_trip() {
        let text = r#"{"group":"Scan","name":"Airband","from_mhz":118.0,"to_mhz":118.1,"step_khz":25,"mode":"AM"}
{"group":"Mine","name":"Pager","mhz":466.075,"squelch_db":-40.5,"decoder":"pocsag"}
{"group":"Bad","name":"no step","mhz":118,"to_mhz":119}
{"group":"Bad","name":"backwards","mhz":119,"to_mhz":118,"step_khz":25}
{"group":"Bad","name":"huge","mhz":1,"to_mhz":6000,"step_khz":0.001}
"#;
        let (entries, bad) = parse_jsonl(text);
        assert_eq!((entries.len(), bad.len()), (2, 3), "{bad:?}");
        let list = merge(Vec::new(), &entries);
        assert_eq!(
            expand(&list[0]),
            vec![
                118_000_000.0,
                118_025_000.0,
                118_050_000.0,
                118_075_000.0,
                118_100_000.0
            ]
        );
        assert_eq!(expand(&list[1]), vec![466_075_000.0]);
        assert_eq!(
            (list[1].squelch_db, list[1].decoder.as_deref()),
            (Some(-40.5), Some("pocsag"))
        );
        let (back, bad) = parse_jsonl(&to_jsonl(&list));
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(merge(Vec::new(), &back), list);
    }

    #[test]
    fn tags_and_colours_round_trip() {
        let text = r##"{"group":"Mine","name":"Club net","mhz":145.5,"tags":["club","Sunday"],"colour":"#ff8800"}
{"group":"Bad","name":"colour","mhz":145.6,"colour":"orange"}
"##;
        let (entries, bad) = parse_jsonl(text);
        assert_eq!((entries.len(), bad.len()), (1, 1), "{bad:?}");
        let list = merge(Vec::new(), &entries);
        assert_eq!((list[0].tags.as_slice(), list[0].colour.as_deref(), list[0].saved), (&["club".to_string(), "Sunday".to_string()][..], Some("#ff8800"), true));
        assert_eq!(parse_colour("#ff8800"), Some([255, 136, 0]));
        assert_eq!(parse_colour("0a0B0c"), Some([10, 11, 12]));
        assert_eq!(parse_colour("#fff"), None);
        assert_eq!(merge(Vec::new(), &parse_jsonl(&to_jsonl(&list)).0), list);
    }

    #[test]
    fn editing_a_list_keeps_notes_and_other_lines() {
        let text = "// mine\n{\"group\":\"A\",\"name\":\"x\",\"mhz\":1.0}\n{\"group\":\"A\",\"name\":\"y\",\"mhz\":2.0}\n";
        let e = |n: &str, mhz| Entry {
            group: "A".into(),
            name: n.into(),
            mhz,
            ..Default::default()
        };
        let t = edit_jsonl(text, "A", "x", Some(&e("x", 3.0)));
        assert_eq!(
            t.lines().collect::<Vec<_>>()[..2],
            ["// mine", r#"{"group":"A","name":"x","mhz":3.0}"#]
        );
        let t = edit_jsonl(&t, "A", "z", Some(&e("z", 4.0)));
        assert!(t.ends_with("\"z\",\"mhz\":4.0}\n"), "{t}");
        let t = edit_jsonl(&t, "A", "y", None);
        let (entries, bad) = parse_jsonl(&t);
        assert!(bad.is_empty());
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["x", "z"]
        );
        assert!(t.starts_with("// mine\n"));
    }
}
