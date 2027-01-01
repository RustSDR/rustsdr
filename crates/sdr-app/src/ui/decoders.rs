//! Decoders that run as their own channel next to a VFO (JS8, 433/868 MHz devices, APRS): one card
//! each in the Decode tab, and one window with what they decoded. Only one decoder runs at a time.

use super::theme;
use crate::app::{App, fmt_hz};
use eframe::egui::{self, RichText, Vec2};
use sdr_ch_radio::Mode;
use sdr_core::Command;
use sdr_session::presence::{HISTORY_MINUTES, Kind, Presence};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

/// The wall clock in Unix seconds (UTC), for every module: `web_time` because
/// `std::time::SystemTime` panics in the browser.
/// NCDXF beacons heard, one row a beacon and a column a band: the weakest power step heard there.
fn ncdxf_chart(ui: &mut egui::Ui, heard: &BTreeMap<(usize, String), (Option<usize>, f64)>) {
    use sdr_dsp::ncdxf::{BANDS_HZ, BEACONS, STEPS_W};
    egui::CollapsingHeader::new(RichText::new("NCDXF beacons heard").strong())
        .default_open(true)
        .show(ui, |ui| {
            egui::Grid::new("ncdxf_chart").striped(true).spacing([14.0, 2.0]).show(ui, |ui| {
                ui.label("");
                for b in BANDS_HZ {
                    ui.label(RichText::new(format!("{:.2} MHz", b as f64 / 1e6)).small().strong().color(theme::TEXT_DIM));
                }
                ui.end_row();
                for call in BEACONS.iter().filter(|c| heard.keys().any(|k| k.1 == **c)) {
                    ui.label(RichText::new(*call).monospace());
                    for band in 0..BANDS_HZ.len() {
                        match heard.get(&(band, call.to_string())) {
                            Some((step, _)) => ui.label(step.map_or("found".into(), |s| format!("{} W", STEPS_W[s]))),
                            None => ui.label(RichText::new("·").color(theme::TEXT_DIM)),
                        };
                    }
                    ui.end_row();
                }
            });
        })
        .header_response
        .on_hover_text("Each beacon's callsign and its four dashes at 100, 10, 1 and 0.1 W: the weakest dash heard on each band, from the keying matched in its 10 s slot. Tune the skimmer's receiver to a beacon frequency (14.100, 18.110, 21.150, 24.930 or 28.200 MHz).");
}

pub(crate) fn unix_now() -> f64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// When something was heard, as local date and time ("2026-03-14 14:03:27"). `now` and `t` are
/// the app's clock (`App::now`).
pub(crate) fn clock(now: f64, t: f64) -> String {
    let age = (now - t).max(0.0);
    crate::platform::local(unix_now() - age).format("%Y-%m-%d %H:%M:%S").to_string()
}

pub(crate) struct DecoderDef {
    /// Channel plugin id, also the event kind it sends.
    pub id: &'static str,
    pub title: &'static str,
    pub what: &'static str,
    pub mode: Mode,
    pub bandwidth_hz: f64,
}

pub(crate) const DECODERS: &[DecoderDef] = &[
    DecoderDef {
        id: "js8",
        title: "JS8 chat",
        what: "Keyboard-to-keyboard messages between radio amateurs on shortwave, readable far below the noise. Tunes to the JS8 calling frequency of the band you pick (USB). Needs a shortwave-capable radio or an RTL-SDR in shortwave mode, and an HF antenna.",
        mode: Mode::Usb,
        bandwidth_hz: 3_200.0,
    },
    DecoderDef {
        id: "ism",
        title: "433 / 868 MHz devices",
        what: "Weather stations, thermometers, doorbells, remote-controlled sockets, blinds and car keys nearby. Shows each device it hears and its readings. Anything it cannot decode yet is listed by kind: pulse patterns, or FSK frames with their bit rate and bytes. Each choice below listens about ±120 kHz around it; pick another if your device is elsewhere in the band.",
        mode: Mode::Am,
        // The plugin decodes ±120 kHz around the frequency: the receiver shows (and hears) all of it.
        bandwidth_hz: 240_000.0,
    },
    DecoderDef {
        id: "zwave",
        title: "Z-Wave smart home",
        what: "Light switches, plugs, sensors, thermostats and locks of a Z-Wave home network. Shows each network (home ID) and node, the frame type and the command (switch on/off, battery, sensor reports). Secured commands are shown as encrypted.",
        mode: Mode::Nfm,
        bandwidth_hz: 200_000.0,
    },
    DecoderDef {
        id: "wmbus",
        title: "Utility meters (Wireless M-Bus)",
        what: "Water, heat, gas and electricity meters and heat cost allocators that report by radio. Shows maker, meter number, type and, when the meter does not encrypt, its readings (volume, energy, temperatures). Encrypted meters are only listed.",
        mode: Mode::Nfm,
        bandwidth_hz: 200_000.0,
    },
    DecoderDef {
        id: "ble_adv",
        title: "Bluetooth LE adverts",
        what: "Phones, watches, trackers, beacons and sensors announcing themselves: name, maker and services. Needs a HackRF (2.4 GHz, 4 MS/s). Addresses are never shown: each device gets a number that lasts only this session.",
        mode: Mode::Nfm,
        bandwidth_hz: 2_000_000.0,
    },
    DecoderDef {
        id: "remote_id",
        title: "Drones (Remote ID)",
        what: "Drones broadcasting Remote ID (required in the EU and USA): serial number, type, position, height, speed and where the pilot is. Needs a HackRF (2.4 GHz, 4 MS/s) for Bluetooth LE on channel 37; the card below adds this computer's Bluetooth (no SDR) and, on Linux, a Wi-Fi dongle. Receive only.",
        mode: Mode::Nfm,
        bandwidth_hz: 2_000_000.0,
    },
    DecoderDef {
        id: "droneid",
        title: "DJI DroneID (opt-in)",
        what: "DJI drones (Mini 2, Air 2 and others of that generation) send their position, height, take-off point, model and where the pilot's phone is, a few times a second in a burst of their own. Off by default: switch it on in Settings › Tuning first. Serial numbers are never shown: each drone gets a number for this session. Needs a HackRF at 15.36 MS/s. Newer DJI drones encrypt it. Receive only.",
        mode: Mode::Nfm,
        bandwidth_hz: 10_000_000.0,
    },
    DecoderDef {
        id: "zigbee",
        title: "Zigbee (IEEE 802.15.4)",
        what: "Zigbee lights, switches and sensors: network (PAN), short addresses and, when not encrypted, the cluster (on/off, level, temperature…). Thread devices (Matter over Thread, tado° X and others) too: with your Thread network key (Decryption keys) their MLE and network management messages are read; Matter itself stays encrypted. Most traffic is encrypted and shown as such. Needs a HackRF (2.4 GHz, 4 MS/s). Long (64-bit) addresses are never shown.",
        mode: Mode::Nfm,
        bandwidth_hz: 2_000_000.0,
    },
    DecoderDef {
        id: "nrf24",
        title: "nRF24 links (2.4 GHz)",
        what: "Hobby radio links built on the nRF24L01+ chip: MySensors home sensors (decoded to their readings), DIY sensor nodes and wireless keyboards and mice. Lists which channels are busy. Addresses are never shown: each device gets a number that lasts only this session. Other payloads are shown by length only, and keyboards and mice by kind only. Needs a HackRF (8 MS/s for 2 Mbit/s), or an RTL-SDR behind a 2.4 GHz downconverter for 250 kbit/s.",
        mode: Mode::Nfm,
        bandwidth_hz: 2_000_000.0,
    },
    DecoderDef {
        id: "ant",
        title: "ANT+ sports sensors",
        what: "Heart-rate straps, bike speed, cadence and power sensors and temperature sensors on ANT+ (2457 MHz): heart rate, cadence, wheel speed, power and temperature. Device numbers are never shown: each sensor gets a number that lasts only this session. Needs a HackRF (2.4 GHz, 4 MS/s).",
        mode: Mode::Nfm,
        bandwidth_hz: 1_000_000.0,
    },
    DecoderDef {
        id: "badger_orion",
        title: "Badger ORION water meters (915 MHz)",
        what: "Badger Meter ORION Endpoint water meters of the newer GIF2020 kind (North America): meter number, model, reading and the day's starting reading in gallons, and a leak flag. The meter hops over 50 channels between 904.56 and 924.56 MHz, a new one every 150 s, so one channel hears it only now and then. Needs a radio at 1.6 MS/s or more. The older, slower ORION meters are in the 433 / 868 MHz devices decoder.",
        mode: Mode::Nfm,
        bandwidth_hz: 400_000.0,
    },
    DecoderDef {
        id: "homeauto",
        title: "868 MHz home automation (MAX!, Homematic, KNX-RF, PCA 301, tado°)",
        what: "Heating and home-automation radios on 868 MHz: eQ-3 MAX! radiator and wall thermostats, window contacts and buttons (set and measured temperature, valve opening, mode, window open, battery), Homematic (BidCoS) devices (message type, switch and dimmer levels, temperature and humidity, valve opening, power meters), KNX RF group telegrams (group address and its value: switch, percent or temperature) on 868.3 MHz, ELV PCA 301 energy plugs (power, energy, on or off) on 868.95 MHz, and tado° V3+ thermostats and bridges on 868.32 MHz (who talks to whom and how often; the readings are encrypted and open with your own system's network key, Key on a tado° row). Device addresses are never shown: each device gets a number that lasts only this session. Homematic IP is encrypted and not shown.",
        mode: Mode::Nfm,
        bandwidth_hz: 200_000.0,
    },
    DecoderDef {
        id: "wisun",
        title: "Wi-SUN smart meters and street lights (868 MHz)",
        what: "Smart electricity meters, street lights and other utility devices on a Wi-SUN network (IEEE 802.15.4g, 863–870 MHz, 50 to 150 kbit/s): network (PAN), frame type (PAN advertisement, data, key exchange) and who talks to whom. Wi-SUN encrypts its data with keys only the network has, so payloads are shown as encrypted. Long (64-bit) addresses are never shown: each device gets a number that lasts only this session. Needs a radio at 0.6 MS/s or more.",
        mode: Mode::Nfm,
        bandwidth_hz: 300_000.0,
    },
    DecoderDef {
        id: "zigbee_subghz",
        title: "Zigbee on 868 / 915 MHz (IEEE 802.15.4 BPSK)",
        what: "Zigbee and other IEEE 802.15.4 devices on the older sub-GHz radio: 868.3 MHz at 20 kbit/s (Europe) and 906–924 MHz at 40 kbit/s (North America), both at once. Network (PAN), short addresses and, when not encrypted, the cluster, as for 2.4 GHz Zigbee. Long (64-bit) addresses are never shown. Needs a radio at 2.4 MS/s or more.",
        mode: Mode::Nfm,
        bandwidth_hz: 1_200_000.0,
    },
    DecoderDef {
        id: "zwave_lr",
        title: "Z-Wave Long Range (912 / 920 MHz)",
        what: "Z-Wave Long Range devices in North America: 100 kbit/s on 912 MHz (channel A) or 920 MHz (channel B). Network (HomeID), node numbers up to 4000, the transmit power each frame states and, when not encrypted, the command. LR frames are not decrypted. Needs a radio at 1.6 MS/s or more.",
        mode: Mode::Nfm,
        bandwidth_hz: 1_200_000.0,
    },
    DecoderDef {
        id: "sigfox",
        title: "Sigfox sensors (868.13 MHz)",
        what: "Sigfox sensors and trackers in Europe: ultra-narrow 100 bit/s bursts anywhere in the 192 kHz band around 868.13 MHz, each message sent up to three times on different frequencies. Device ID, sequence number, payload bytes and the MAC (not checked); payloads are not decrypted. Needs a radio at 250 kS/s or more.",
        mode: Mode::Nfm,
        bandwidth_hz: 200_000.0,
    },
    DecoderDef {
        id: "wifi_beacon",
        title: "Wi-Fi beacons (2.4 GHz)",
        what: "The Wi-Fi networks around: each access point's beacon, sent at 1 Mbit/s with the old 802.11b radio (DSSS) by most 2.4 GHz access points. Network name (SSID), channel and signal level; the access point's address (BSSID) is shown only as a number. Newer OFDM frames (802.11g/n/ac/ax) are not decoded. Needs a radio at 11 MS/s or more; a HackRF at 20 MS/s is best.",
        mode: Mode::Nfm,
        bandwidth_hz: 20_000_000.0,
    },
    DecoderDef {
        id: "dect",
        title: "DECT cordless phones (base stations)",
        what: "Cordless-phone base stations nearby (DECT, 1880–1900 MHz): whether each supports GAP and what else it announces, which carriers and time slots are busy, how many handsets are in a call, signal level and whether a call switched encryption on. Metadata only: never voice, numbers or handset identities, and nothing is decrypted. Base IDs are codes that change every session. Needs a HackRF: the RTL-SDR's tuner does not reach 1.88 GHz.",
        mode: Mode::Nfm,
        bandwidth_hz: 1_728_000.0,
    },
    DecoderDef {
        id: "aprs",
        title: "APRS (radio amateur positions)",
        what: "Positions, weather reports and short messages sent by radio amateurs on 2 m, at 1200 or 9600 baud. Stations appear on the map. Tunes to the APRS frequency you pick (FM).",
        mode: Mode::Nfm,
        bandwidth_hz: 12_500.0,
    },
    DecoderDef {
        id: "ft8",
        title: "FT8 / FT4 (weak-signal contacts)",
        what: "The most used digital mode on shortwave: short, automatic contacts between radio amateurs worldwide, decodable far below the noise. Every 15 s (FT8) or 7.5 s (FT4) you see who called whom, their grid square and signal report. The LF and MF bands carry FST4 (slots of 15 s to 30 min) and FST4W beacons (2 to 30 min), slower and weaker still; JT65 and JT9, the one-minute modes before FT8, are still heard on 14.076 and 14.078 MHz, and MSK144 catches meteor-scatter pings on 6 and 2 m. Needs the computer clock right to within about a second.",
        mode: Mode::Usb,
        bandwidth_hz: 3_200.0,
    },
    DecoderDef {
        id: "wspr",
        title: "WSPR (propagation beacons)",
        what: "Tiny beacons, often under a watt, that radio amateurs leave running to test which paths are open. Every 2 minutes (on even UTC minutes) you see who was heard, their grid square, power and signal-to-noise ratio, and how far away they are once your location is set; spots appear on the map. Needs the computer clock right to within about a second. An RTL-SDR needs direct sampling (or an upconverter) for these shortwave frequencies.",
        mode: Mode::Usb,
        bandwidth_hz: 3_000.0,
    },
    DecoderDef {
        id: "rtty",
        title: "RTTY (radioteletype)",
        what: "Typed text sent as two tones: radio amateurs chatting and in contests, and weather services such as the German DWD. Speed (45–75 baud), shift and polarity are found automatically; the strongest signal within ±3 kHz is decoded. Needs shortwave reception (an RTL-SDR in direct-sampling mode or with an upconverter) and an HF antenna.",
        mode: Mode::Usb,
        bandwidth_hz: 3_200.0,
    },
    DecoderDef {
        id: "psk",
        title: "PSK31 (keyboard chat)",
        what: "Radio amateurs typing to each other live, letter by letter, in narrow signals about 60 Hz wide. Every PSK31 to PSK500 signal in the passband (and QPSK31/63 and the robust PSK125R/250R/500R, with error correction) is decoded at once, each on its own line with its audio frequency, so you see the whole band segment like a PSK reporter. Needs shortwave reception (an RTL-SDR in direct-sampling mode or with an upconverter) and an HF antenna.",
        mode: Mode::Usb,
        bandwidth_hz: 3_200.0,
    },
    DecoderDef {
        id: "skimmer",
        title: "Skimmer (every CW or RTTY station at once)",
        what: "Lists who is on the air across a whole band segment: every Morse (CW) or RTTY signal in the channel is decoded at once, and each station's callsign appears with its frequency and speed as soon as it sends it after DE or twice. Like the skimmers behind the Reverse Beacon Network, but on your own receiver. Pick CW or RTTY with the preset. Needs shortwave reception (an RTL-SDR in direct-sampling mode or with an upconverter) and an HF antenna.",
        mode: Mode::Usb,
        bandwidth_hz: 40_000.0,
    },
    DecoderDef {
        id: "timesig",
        title: "Time signals (DCF77, MSF, TDF, WWVB, JJY)",
        what: "The longwave stations that set radio-controlled clocks: DCF77 (Germany, 77.5 kHz), MSF (UK, 60 kHz), TDF (France, 162 kHz), WWVB (USA, 60 kHz) and JJY (Japan, 40 and 60 kHz, in Japan Standard Time). Each minute shows the date, time and time zone the station sends, and notes such as a coming change to summer time. The station is found from the signal by itself. Tune exactly to the carrier. Needs longwave reception: an RTL-SDR in direct-sampling mode or with an upconverter, and a long wire or a loop; best at night.",
        mode: Mode::Am,
        bandwidth_hz: 1_000.0,
    },
    DecoderDef {
        id: "wxsat",
        title: "Weather satellite pictures",
        what: "Pictures of the clouds straight from Russian Meteor-M weather satellites (LRPT) as they pass overhead, 3–4 times a day for about 10 minutes each. Use a V-dipole antenna outdoors: two 53 cm legs 120° apart, lying flat, the V opening towards the south. The older NOAA satellites (APT) are switched off; their mode is kept for recordings. With a dish, an LNA and a fast radio (HackRF, Airspy): sharper AVHRR pictures from MetOp (AHRPT, 1701.3 MHz) and from NOAA HRPT recordings, and the GOES geostationary image files (HRIT, 1694.1 MHz). The Map can lay a picture over the ground it shows.",
        mode: Mode::Wfm,
        bandwidth_hz: 150_000.0,
    },
    DecoderDef {
        id: "cubesat",
        title: "Amateur satellites (cubesat telemetry)",
        what: "Telemetry packets from small amateur and university satellites (cubesats) as they pass overhead, about 10 minutes at a time: AX.25 at 1200 baud (AFSK) and FSK from 1200 to 19200 baud (G3RUH), GOMspace AX100 and U482C frames, CCSDS, USP, GEOSCAN, Mobitex and SMOG-P frames, and BPSK at 400–9600 baud with AX.25, CCSDS or AO-40 FEC. Each frame shows the callsigns and its bytes as hex and text; type the satellite's name to label what you receive. Tune the satellite's downlink yourself. The Doppler shift (up to ±10 kHz on 70 cm) is followed either by Track Doppler in the Map's Satellites view or, for the satellite picked there, by the decoder itself. Telemetry values are shown once you download the satellite's layout from the SatNOGS decoders list.",
        mode: Mode::Nfm,
        bandwidth_hz: 25_000.0,
    },
    DecoderDef {
        id: "falcon9",
        title: "Falcon 9 telemetry (2232.5 MHz)",
        what: "The downlink of a Falcon 9 rocket's second stage on 2232.5 MHz, during and for a while after a launch: its GPS lines as text, and its onboard video saved as a .ts file in the recordings folder (play it in VLC; RustSDR does not show it). Needs a radio at 8 MS/s (HackRF) and an S-band antenna (a dish or helix) aimed at the stage.",
        mode: Mode::Nfm,
        bandwidth_hz: 6_000_000.0,
    },
    DecoderDef {
        id: "sstv",
        title: "Pictures (SSTV, weather fax)",
        what: "Pictures sent as sound: slow-scan TV between radio amateurs (and from the space station during its SSTV events), and the weather charts the German weather service broadcasts by radiofax. The SSTV mode is found from the code each picture starts with; you see it drawn line by line. Shortwave needs a shortwave-capable radio or an RTL-SDR in shortwave mode.",
        mode: Mode::Usb,
        bandwidth_hz: 3_000.0,
    },
    DecoderDef {
        id: "atv",
        title: "Analog TV and FPV video",
        what: "Shows analog video pictures: 5.8 GHz drone (FPV) cameras and amateur TV. PAL and NTSC, black-and-white or colour, found automatically. Needs a wide view: a HackRF at 10–20 MS/s gives a sharp colour picture; an RTL-SDR (2.4 MS/s) only a blurry black-and-white one of AM signals.",
        mode: Mode::Am,
        bandwidth_hz: 250_000.0,
    },
    DecoderDef {
        id: "ais",
        title: "Ships (AIS)",
        what: "Ships report their name, position, speed, course and destination by radio. Ships within range (often 20–40 km from the coast, more with a high antenna) appear on the map. Listens to both AIS channels at once.",
        mode: Mode::Nfm,
        bandwidth_hz: 75_000.0,
    },
    DecoderDef {
        id: "sonde",
        title: "Radiosondes (weather balloons)",
        what: "Weather balloons (radiosondes) overhead report their position, altitude and temperature by radio twice a day from most airports. Decodes the Vaisala RS41 (serial, GPS position and height, climb rate, battery and temperature), Graw DFM, Meteomodem M10/M20, InterMet iMet, Meisei iMS-100/RS-11G, Meteolabor SRS-C50, Meteo-Radiy MRZ-H1, Lockheed Martin LMS6, Changfeng CF-06, Meteosis MTS01, Weathex WxR-301D, Changfeng GTH3, PS-B3 and the NCAR RD41 dropsonde (type, serial, position, height, speed and weather readings), the Vaisala RS92 (serial and weather readings, and its position once you download the GPS almanac), and the Horus Binary v1/v2/v3 telemetry of amateur high-altitude balloons (near 434 MHz). Balloons in range (often hundreds of km at altitude) appear on the map. The demo radio has an RS41 on 405.1 MHz, a DFM-09 on 405.3 and an M10 on 404.5.",
        mode: Mode::Nfm,
        bandwidth_hz: 20_000.0,
    },
    DecoderDef {
        id: "freedv",
        title: "FreeDV digital voice (shortwave)",
        what: "Radio amateurs talking with FreeDV, an open digital voice mode for shortwave: the hiss-free speech of FreeDV's RADE V1 and V2 modes, plus the signal's strength and how far off tune it is. You can transcribe what is said, like any receiver. The decoder is the FreeDV project's own, built on this computer the first time you press Install (about a minute; needs CMake and a C compiler); RustSDR does not include it. Its Mondrian mode receives Mondrian, another neural HF voice, and names each station by the callsign and locator it sends (no install needed for that; its voice needs a 15 MB or 3.2 MB download). Needs shortwave reception (an RTL-SDR in direct-sampling mode or with an upconverter) and an HF antenna; most activity is on 14.236 and 7.174 MHz. The demo radio has a Mondrian station on 14.236 MHz.",
        mode: Mode::Usb,
        bandwidth_hz: 3_000.0,
    },
    DecoderDef {
        id: "tetra",
        title: "TETRA (professional radio)",
        what: "Who is on a TETRA professional/dispatch network (the radio used by many emergency and transport services): the cell's country and network (MCC/MNC), colour code and location area, call setup/grant/release with the talking parties' IDs (SSI), short data (SDS) text and status messages, and position reports — shown on the map. Speech is not decoded yet (the demo cell's call plays). Encrypted calls are detected, marked, and left silent; this receiver never decrypts. The demo radio has a cell on 390.0 MHz.",
        mode: Mode::Nfm,
        bandwidth_hz: 25_000.0,
    },
    DecoderDef {
        id: "stdc",
        title: "Inmarsat STD-C EGC (maritime safety)",
        what: "Maritime-safety and commercial broadcasts from the Inmarsat-C satellites: SafetyNET navigational and weather warnings, search-and-rescue alerts, and FleetNET group messages. These are broadcast to sea areas, not to any one ship. Needs an L-band (~1.5 GHz) patch or helix antenna aimed at the satellite, with an inline LNA powered through the bias tee (turn it on in device settings); the signal is weak. Only broadcast messages are shown; no individual-vessel traffic is decoded. The demo radio carries one on 1537.70 MHz.",
        mode: Mode::Usb,
        bandwidth_hz: 5_000.0,
    },
    DecoderDef {
        id: "vor",
        title: "VOR & ILS (aviation navaids)",
        what: "The beacons aircraft steer by. A VOR tells which radial you are on: your direction from the station in degrees, with a quality figure. An ILS localizer or glideslope tells how far off the approach course or glide path you are (DDM) and which way to fly. Both send a Morse ident, shown as letters. Tune your nearest VOR or ILS from an aviation chart; the demo radio has a VOR on 114.5 MHz and a localizer on 110.3 MHz.",
        mode: Mode::Am,
        bandwidth_hz: 25_000.0,
    },
    DecoderDef {
        id: "acars",
        title: "ACARS & VDL2 (aircraft messages)",
        what: "Text messages between airliners and their airlines: departure and arrival reports, weather, fuel, maintenance. ACARS is the older AM signal you can hear as a short buzz; VDL2 is its faster digital successor and also tells which aircraft (ICAO address) sent it. Over the oceans the same messages go by Inmarsat satellite: the aero bands (1545 MHz, an L-band patch as for STD-C) show what ground stations send to aircraft. ADS-C position reports put the plane on the map. Aircraft heard by ADS-B in another tab show their messages in the map's aircraft list.",
        mode: Mode::Am,
        bandwidth_hz: 12_500.0,
    },
    DecoderDef {
        id: "hfdl",
        title: "HFDL (aircraft messages on shortwave)",
        what: "Airliners over the oceans and far from land send their ACARS messages and positions on shortwave, to a handful of ground stations around the world (Shannon and Reykjavik are heard well in Europe). Shows the ground stations' squitters, aircraft logging on and off, their positions on the map and their ACARS messages. Tune a ground station's frequency in USB. Needs shortwave reception (an RTL-SDR in direct-sampling mode or with an upconverter) and a long wire or HF antenna.",
        mode: Mode::Usb,
        bandwidth_hz: 3_200.0,
    },
    DecoderDef {
        id: "uat",
        title: "UAT aircraft (978 MHz, USA)",
        what: "Light aircraft in the USA below 18,000 ft send their position on 978 MHz (UAT) instead of, or as well as, 1090 MHz, and ground stations relay the traffic around them (TIS-B, ADS-R). They appear on the map and in the aircraft list with callsign, altitude, speed and track, next to the 1090 MHz ones. Needs at least 2 MS/s; an antenna made for 1090 MHz works. There is no UAT in Europe. The ground stations' text weather and flight information (FIS-B: METAR, TAF, winds aloft, NOTAMs, airspace status) is listed too, and its weather radar (NEXRAD) and the outlines of temporary flight restrictions and other airspace are drawn on the map.",
        mode: Mode::Nfm,
        bandwidth_hz: 1_300_000.0,
    },
    DecoderDef {
        id: "navtex",
        title: "NAVTEX (ship warnings)",
        what: "Navigational and weather warnings that coast stations broadcast to ships as text, listed by station and type (navigational warning, weather, search and rescue…). Each station sends in fixed time slots every 4 hours. Needs reception below 30 MHz (direct sampling or an upconverter) and a long-wire antenna; at night 0.518 MHz carries hundreds of kilometres.",
        mode: Mode::Usb,
        bandwidth_hz: 3_200.0,
    },
    DecoderDef {
        id: "dsc",
        title: "DSC (marine distress calls)",
        what: "Digital selective calls between ships and coast stations: routine calls, safety and urgency calls and distress alerts, with the caller's identity (MMSI). Distress alerts carry a position, which appears on the map. VHF channel 70 is heard near the coast with a marine or 2 m antenna.",
        mode: Mode::Nfm,
        bandwidth_hz: 12_500.0,
    },
    DecoderDef {
        id: "sarsat",
        title: "Distress beacons (COSPAS-SARSAT 406 MHz)",
        what: "Emergency beacons of ships (EPIRB), aircraft (ELT) and hikers (PLB) calling the rescue satellites on 406 MHz: the beacon's 15-character ID, its country, the kind of beacon and, from beacons with GPS, its position on the map (rounded to about 1 km). Self-tests are marked; real alerts are rare. First-generation beacons and the newer second-generation ones (a 1 s spread-spectrum burst on 406.050 MHz) are both read.",
        mode: Mode::Nfm,
        bandwidth_hz: 150_000.0,
    },
    DecoderDef {
        id: "same",
        title: "Weather & emergency alerts (SAME/EAS)",
        what: "The data burst that opens an Emergency Alert System or NOAA Weather Radio warning (NWR is 162.400–162.550 MHz NBFM). Reads the alert header: who sent it, the event (tornado, flash flood, test…), the counties it covers (FIPS codes), how long it is valid, when it was issued and the sending station. The spoken message that follows is just the radio's audio. Tune to your local NWR channel (162.400–162.550 MHz, NBFM).",
        mode: Mode::Nfm,
        bandwidth_hz: 16_000.0,
    },
    DecoderDef {
        id: "iridium",
        title: "Iridium satellites (ring alerts)",
        what: "The ring alerts every Iridium satellite sends on 1626.27 MHz: the satellite's number, the spot beam, and on the map both where the satellite is and where the beam's centre falls on the ground. How many phones a ring alert pages is shown; who they are is not decoded. Works with an RTL-SDR and an L-band antenna (a GPS or Inmarsat patch works) with a clear view of the sky.",
        mode: Mode::Usb,
        bandwidth_hz: 100_000.0,
    },
    DecoderDef {
        id: "pager",
        title: "Pagers (POCSAG / FLEX)",
        what: "Pager messages: numeric pages, text pages and tone alerts. POCSAG at 512, 1200 and 2400 baud, FLEX at 1600, 3200 and 6400 bit/s and the older GSC (Golay) pagers at 600 baud, all found automatically. Pagers still carry fire-brigade alerts, hospital calls and the radio amateur DAPNET network. Each message shows the pager address (capcode). FLEX decoding is new and not yet checked against a real network.",
        mode: Mode::Nfm,
        bandwidth_hz: 12_500.0,
    },
    DecoderDef {
        id: "tones",
        title: "DTMF & selective call",
        what: "Tone signalling on FM channels: DTMF key strings (repeater and link control, phone patches), 5-tone selective calls (CCIR, ZVEI, EEA, EIA, found automatically) that groups, fire brigades and taxi fleets use to call one radio, the short data bursts (MDC1200, FleetSync) that name the radio at the start or end of a call, with emergency and status, two-tone fire and EMS pages (Motorola Quick Call II, Plectron) with their pager codes, and SELCAL calls to aircraft on HF (USB), and the end-of-train boxes of North American, Indian and Australian freight trains (brake pressure, motion, marker light).",
        mode: Mode::Nfm,
        bandwidth_hz: 12_500.0,
    },
    DecoderDef {
        id: "digital",
        title: "Digital voice and speech (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)",
        what: "Who is talking on digital two-way radio: radio IDs, talkgroup or private call, colour code, talker alias, GPS positions and text messages from DMR repeaters and walkie-talkies, dPMR446, NXDN and P25 (with trunking control channels), the MPT 1327 analog trunking control channels, and callsigns, messages and positions from the amateur modes System Fusion, D-Star and M17. Speech is decoded and played (AMBE+2, D-Star AMBE and P25/YSF IMBE; not M17's Codec 2); encrypted calls are marked and stay silent. A signed M17 stream is checked against the public keys you add (Decryption keys › M17 signatures) and shows as signed by whom, valid or invalid.",
        mode: Mode::Nfm,
        bandwidth_hz: 12_500.0,
    },
    DecoderDef {
        id: "lora",
        title: "LoRa · Meshtastic · MeshCore",
        what: "Off-grid text messages, positions and sensor data from Meshtastic and MeshCore mesh radios nearby, and radio amateur positions sent with LoRa APRS on 433.775 MHz. Messages are decoded on the channels whose key you enter in Decryption keys (one click adds the public default channels), others show as encrypted. Nodes that send their position appear on the map. LoRaWAN sensor frames show their header only, with devices as labels.",
        mode: Mode::Nfm,
        bandwidth_hz: 12_500.0,
    },
    DecoderDef {
        id: "cellscan",
        title: "Calibrate (clock error from GSM cells)",
        what: "Measures how far off your radio's clock is, using a GSM mobile phone mast as the reference (they are accurate to 0.05 ppm). Pick a channel where the spectrum shows a strong, always-on 200 kHz carrier; the result shows the error and Apply corrects the radio. Reads only the cell's public broadcast (network, area and cell number), never calls or messages. `rustsdr calibrate` scans the whole band for you.",
        mode: Mode::Nfm,
        bandwidth_hz: 200_000.0,
    },
    DecoderDef {
        id: "gsm",
        title: "GSM cell info",
        what: "Decodes a GSM mobile mast's public broadcast (System Information) and shows the network and cell it identifies: ARFCN, BSIC, MCC/MNC, area (LAC), cell id, access parameters and the neighbour-cell list. Receive-only and broadcast-only — never calls, messages, voice or any subscriber identity. Decoded frames export to a Wireshark .pcap (GSMTAP) or stream live to 127.0.0.1:4729. Pick a strong, always-on 200 kHz carrier; the demo radio has a cell on 947.0 MHz. Scan cells on the same page lists the LTE, UMTS and 5G cells around you with their cell numbers and levels.",
        mode: Mode::Nfm,
        bandwidth_hz: 200_000.0,
    },
    DecoderDef {
        id: "dvbt",
        title: "Digital TV (DVB-T)",
        what: "Finds digital TV multiplexes: Scan sweeps the TV bands and lists each multiplex with its settings (DVB-T or DVB-T2, carriers, guard interval, modulation, code rate, cell id, signal quality). With a wideband radio such as a HackRF, Start on a DVB-T multiplex also lists its programmes and records one as a .ts file for VLC.",
        mode: Mode::Am,
        bandwidth_hz: 250_000.0,
    },
    DecoderDef {
        id: "datv",
        title: "Amateur digital TV (DVB-S/S2, QO-100)",
        what: "Receives amateur digital TV: the QO-100 satellite's wideband transponder through a 10 GHz LNB, and terrestrial DATV on 70 and 23 cm. DVB-S and DVB-S2 (QPSK and 8PSK) at the symbol rates hams use, 66k–2M symbols/s; the standard, MODCOD and phase are found by themselves, the symbol rate is picked on the page. Shows the reception and the service names, and records the transport stream as a .ts file for VLC. Pictures and sound are not decoded in RustSDR. The demo radio has the QO-100 beacon at 741.5 MHz (as a 9750 MHz LNB gives it).",
        mode: Mode::Am,
        bandwidth_hz: 250_000.0,
    },
    DecoderDef {
        id: "dab",
        title: "DAB+ digital radio",
        what: "Plays DAB and DAB+ digital radio stations (Band III, 174–240 MHz) and shows the station list and the text each station sends (song, show). Pick the block your area uses; an RTL-SDR is enough. The demo radio has an ensemble on 5A.",
        mode: Mode::Wfm,
        // The whole ensemble block the plugin decodes (it plays the station itself).
        bandwidth_hz: 1_536_000.0,
    },
    DecoderDef {
        id: "drm",
        title: "DRM (Digital Radio Mondiale, shortwave)",
        what: "Plays DRM digital shortwave/medium-wave broadcasts (robustness modes A–D) and shows the station label, country, services and text message, a live constellation with MER/SNR, and the detected mode. Because DRM is below 30 MHz, a plain RTL-SDR needs its direct-sampling mode (Settings › Device) or an upconverter; the Blog V4 has a built-in one. The demo radio has a station on 3.965 MHz. (Not DMR.)",
        mode: Mode::Am,
        bandwidth_hz: 10_000.0,
    },
    DecoderDef {
        id: "gnss",
        title: "Satellite navigation (GPS + Galileo)",
        what: "Receives the GPS and Galileo navigation satellites overhead, or the Russian GLONASS ones on their own band, and works out your own position from them. Shows a sky plot of which satellites are in view with their signal strength, and the fix on the map. Needs an active L-band antenna: turn on the receiver's bias tee (RTL-SDR settings), or the satellites are too weak to hear. The demo radio has a set of satellites on L1.",
        mode: Mode::Nfm,
        bandwidth_hz: 2_000_000.0,
    },
];

/// Draws a QAM constellation scatter (equalised data cells) from a JSON array of `[i, q]` pairs.
pub(crate) fn constellation(ui: &mut egui::Ui, points: &Value) {
    let pts: Vec<[f32; 2]> = points
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let p = p.as_array()?;
                    Some([p.first()?.as_f64()? as f32, p.get(1)?.as_f64()? as f32])
                })
                .collect()
        })
        .unwrap_or_default();
    let size = 170.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::PANEL);
    let c = rect.center();
    let axis = (0.5, theme::BORDER);
    painter.line_segment([egui::pos2(rect.left(), c.y), egui::pos2(rect.right(), c.y)], axis);
    painter.line_segment([egui::pos2(c.x, rect.top()), egui::pos2(c.x, rect.bottom())], axis);
    let sc = size / 2.0 / 1.3;
    for [i, q] in pts {
        let p = egui::pos2(c.x + i * sc, c.y - q * sc);
        if rect.contains(p) {
            painter.circle_filled(p, 1.3, theme::GOOD);
        }
    }
}

/// A 4-FSK symbol diagram (as SDR++ shows for M17): each symbol's level against time, the four
/// levels at ±1 and ±1/3. Four thin bands mean a clean signal; smeared bands, noise or mistuning.
fn symbol_diagram(ui: &mut egui::Ui, p: &Value) {
    let v: Vec<f32> = p["symbols"].as_array().into_iter().flatten().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
    let (w, h) = (300.0, 110.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::PANEL);
    let y = |x: f32| rect.center().y - x * h / 2.0 / 1.4;
    for l in [-1.0, -1.0 / 3.0, 1.0 / 3.0, 1.0] {
        painter.line_segment([egui::pos2(rect.left(), y(l)), egui::pos2(rect.right(), y(l))], (0.5, theme::BORDER));
    }
    for (i, &x) in v.iter().enumerate() {
        let p = egui::pos2(rect.left() + (i as f32 + 0.5) * w / v.len().max(1) as f32, y(x));
        if rect.contains(p) {
            painter.circle_filled(p, 1.6, theme::GOOD);
        }
    }
    resp.on_hover_text(format!("{} symbols of {} after its sync: four thin bands at the lines are a clean signal", v.len(), p["protocol"].as_str().unwrap_or("")));
}

/// (label, Hz, explanation, plugin preset; "" = the plugin's defaults).
pub(crate) type BandRow = (&'static str, f64, &'static str, &'static str);

/// config/decoder-bands.json with your own file over it, read once.
fn decoder_bands() -> &'static [sdr_catalog::DecoderBands] {
    static DEFS: std::sync::OnceLock<Vec<sdr_catalog::DecoderBands>> = std::sync::OnceLock::new();
    DEFS.get_or_init(|| {
        let mut defs: Vec<sdr_catalog::DecoderBands> = sdr_catalog::load_once("decoder-bands");
        let (base, _) = sdr_catalog::load::<sdr_catalog::DecoderBands>(&sdr_catalog::Builtin, None, "decoder-bands");
        for d in &mut defs {
            let Some(base) = base.iter().find(|b| b.decoder == d.decoder) else { continue };
            // A card with no bands in your file keeps the built-in ones: every card needs one.
            if d.bands.is_empty() {
                d.bands = base.bands.clone();
            }
            // Radio fields an older file leaves out come from the built-in band with the same
            // frequency and preset.
            for b in &mut d.bands {
                let Some(o) = base.bands.iter().find(|o| o.hz == b.hz && o.preset == b.preset) else { continue };
                b.mode = b.mode.take().or_else(|| o.mode.clone());
                b.bandwidth_hz = b.bandwidth_hz.or(o.bandwidth_hz);
                b.sample_rate_hz = b.sample_rate_hz.or(o.sample_rate_hz);
                b.settings = b.settings.take().or_else(|| o.settings.clone());
            }
        }
        defs
    })
}

impl DecoderDef {
    /// Band `i` with its radio needs (the first band if `i` is out of range).
    pub(crate) fn band(&self, i: usize) -> &'static sdr_catalog::DecoderBand {
        let bands = &decoder_bands().iter().find(|d| d.decoder == self.id).expect("every card has bands").bands;
        bands.get(i).unwrap_or(&bands[0])
    }

    /// Where it is used (config/decoder-bands.json, read once).
    pub(crate) fn bands(&self) -> &'static [BandRow] {
        static ALL: std::sync::OnceLock<Vec<(&'static str, Vec<BandRow>)>> = std::sync::OnceLock::new();
        let all = ALL.get_or_init(|| {
            decoder_bands()
                .iter()
                .map(|d| (d.decoder.as_str(), d.bands.iter().map(|b| (b.label.as_str(), b.hz, b.about.as_str(), b.preset.as_str())).collect()))
                .collect()
        });
        all.iter().find(|d| d.0 == self.id).map_or(&[], |d| d.1.as_slice())
    }
}

pub(crate) fn def(id: &str) -> Option<&'static DecoderDef> {
    DECODERS.iter().find(|d| d.id == id)
}

/// Decoders that produce their own sound (voice or broadcast audio) in place of the analog demod:
/// the raw demod must stay muted whatever the "hear data decoders" setting says, or the user would
/// hear hiss mixed under the decoded audio. Every other decoder is data-only; whether its raw demod
/// is muted is the user's `hear_data_audio` choice (default off → muted, so ADS-B/pagers/etc. are
/// silent out of the box).
/// The Decode tab's search: the typed words, and how many cards matched this frame.
pub(crate) struct Search {
    words: Vec<String>,
    pub(crate) shown: usize,
}

impl Search {
    pub(crate) fn new(text: &str) -> Self {
        Self { words: text.to_lowercase().split_whitespace().map(String::from).collect(), shown: 0 }
    }

    /// Whether a card with these texts shows: every typed word is in one of them.
    pub(crate) fn shows(&mut self, texts: &[&str]) -> bool {
        let all = texts.join(" ").to_lowercase();
        let ok = self.words.iter().all(|w| all.contains(w.as_str()));
        self.shown += ok as usize;
        ok
    }
}

pub(crate) fn plays_own_audio(id: &str) -> bool {
    matches!(id, "atv" | "dab" | "drm" | "digital" | "tetra" | "flow" | "freedv")
}

/// A running decoder's name; the flowgraph (Tools) is not a card but counts as one.
pub(crate) fn title(id: &str) -> &str {
    def(id).map_or(if id == "flow" { "Flowgraph" } else { id }, |d| d.title)
}

/// A 433/868 MHz device and its last readings.
pub(crate) struct Device {
    /// The decoder that heard it (its event kind: ism, zwave, wmbus, …).
    pub kind: String,
    pub protocol: String,
    pub id: String,
    pub last: Value,
    pub count: u32,
    pub seen: f64,
    /// The decoder's stable ID of the device (a keyed hash of its address), kept from its events
    /// for a key entered on the row; never shown.
    pub sid: Option<String>,
}

/// How often a device the user marked as their own is heard, by local hour of day — so they can see
/// what a nearby receiver could log about them. Its fixed ID is kept in the clear (the user's own
/// device, like the own-keys rule); every other device stays counts-only and hashed (see
/// `sdr_session::presence`). Persisted in `Prefs`.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct OwnDevice {
    /// "<protocol> <id>", for the panel.
    pub label: String,
    /// Count heard in each local hour (0…23).
    pub hours: [u32; 24],
    /// Last heard, Unix seconds.
    pub last: f64,
}

/// Device kinds whose ID is a fixed, cleartext address, so marking one "mine" is meaningful across
/// sessions: 433/868 OOK devices (remotes, alarm sensors, tyre sensors) and wireless meters. Other
/// kinds hash the address per session, so a mark could not be matched again.
pub(crate) const OWN_KINDS: &[&str] = &["ism", "wmbus", "badger_orion"];

/// Record that a marked device (`key` = "<kind> <protocol> <id>") was heard at Unix time `now`,
/// bumping its local hour-of-day slot; an unmarked key is ignored, so nothing is tracked until the
/// user stars the device.
pub(crate) fn own_heard(own: &mut BTreeMap<String, OwnDevice>, key: &str, now: f64) {
    if let Some(o) = own.get_mut(key) {
        o.hours[chrono::Timelike::hour(&crate::platform::local(now)) as usize] += 1;
        o.last = now;
    }
}

/// A 24-cell heat strip of counts by hour of day, shaded against its own busiest hour (left 00:00,
/// right 23:00). `tz` names the time zone in the hover ("UTC" or "local").
fn hour_strip(ui: &mut egui::Ui, row: &[u32; 24], label: &str, tz: &str) {
    let peak = *row.iter().max().unwrap_or(&0);
    let strip = ui.available_width().clamp(96.0, 360.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(strip, 12.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::PANEL);
    let w = rect.width() / 24.0;
    for (h, &n) in row.iter().enumerate() {
        let a = if peak == 0 { 0 } else { (n as f32 / peak as f32 * 255.0) as u8 };
        let cell = egui::Rect::from_min_size(egui::pos2(rect.left() + h as f32 * w, rect.top()), Vec2::new(w - 0.5, rect.height()));
        painter.rect_filled(cell, 0.0, egui::Color32::from_rgba_unmultiplied(theme::ACCENT.r(), theme::ACCENT.g(), theme::ACCENT.b(), a));
    }
    let busiest = row.iter().enumerate().max_by_key(|(_, n)| **n).map(|(h, _)| h).unwrap_or(0);
    resp.on_hover_text(format!("{label}: busiest around {busiest:02}:00 {tz}"));
}

/// A 4-cell heat strip of counts by season ([`sdr_session::presence::SEASONS`]), shaded against its
/// own busiest season. Mirrors [`hour_strip`] for the yearly pattern.
fn season_strip(ui: &mut egui::Ui, row: &[u32; 4], label: &str) {
    use sdr_session::presence::SEASONS;
    let peak = *row.iter().max().unwrap_or(&0);
    let strip = ui.available_width().clamp(96.0, 360.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(strip, 12.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::PANEL);
    let w = rect.width() / 4.0;
    for (s, &n) in row.iter().enumerate() {
        let a = if peak == 0 { 0 } else { (n as f32 / peak as f32 * 255.0) as u8 };
        let cell = egui::Rect::from_min_size(egui::pos2(rect.left() + s as f32 * w, rect.top()), Vec2::new(w - 0.5, rect.height()));
        painter.rect_filled(cell, 0.0, egui::Color32::from_rgba_unmultiplied(theme::ACCENT.r(), theme::ACCENT.g(), theme::ACCENT.b(), a));
    }
    let busiest = row.iter().enumerate().max_by_key(|(_, n)| **n).map(|(s, _)| SEASONS[s]).unwrap_or(SEASONS[0]);
    resp.on_hover_text(format!("{label}: busiest in {busiest} ({})", SEASONS.join(", ")));
}

/// A row's position: its own fields, or (APRS, mesh) where its sender's station was last heard.
pub(crate) fn row_pos(p: &Value, stations: &BTreeMap<String, Station>) -> Option<(f64, f64)> {
    for o in [p, &p["position"], &p["gps"], &p["fix"]] {
        if let (Some(la), Some(lo)) = (o["lat"].as_f64(), o["lon"].as_f64()) {
            return Some((la, lo));
        }
    }
    let s = stations.get(p["from"].as_str()?)?;
    s.lat.zip(s.lon)
}

/// "View on map" on a row with a position; sets `goto`, which opens the Map tab centred there.
pub(crate) fn map_button(ui: &mut egui::Ui, pos: Option<(f64, f64)>, goto: &mut Option<(f64, f64)>) {
    if let Some(p) = pos
        && ui.small_button("🗺  View on map").on_hover_text("Open the Map tab centred here").clicked()
    {
        *goto = Some(p);
    }
}

/// An APRS station and where it was last.
pub(crate) struct Station {
    pub call: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub symbol: String,
    pub comment: String,
    pub seen: f64,
    pub count: u32,
}

impl Station {
    fn new(call: String, symbol: &str, seen: f64) -> Self {
        Self { call, lat: None, lon: None, symbol: symbol.into(), comment: String::new(), seen, count: 0 }
    }
}

/// Stations kept per tab; past it the one heard longest ago goes.
const STATIONS_MAX: usize = 2000;

/// A picture from the SSTV / fax decoder, as RGB rows.
pub(crate) struct Picture {
    pub mode: String,
    pub width: usize,
    pub rgb: Vec<u8>,
    pub done: bool,
    pub tex: super::tiles::Tiles,
    pub dirty: bool,
}

/// Pictures kept: the one being received and the last few finished.
const PICTURES_MAX: usize = 6;
/// Rows past this are dropped: about 45 MB for a fax chart, ten times a usual one.
const PICTURE_ROWS_MAX: usize = 8192;

impl Picture {
    /// Puts one decoded row (RGB, or grey when `grey`) in place; wrong-sized rows are ignored.
    fn put_row(&mut self, row: usize, px: &[u8], grey: bool) {
        let w = self.width * 3;
        let rgb: Vec<u8> = if grey {
            px.iter().flat_map(|&v| [v; 3]).collect()
        } else {
            px.to_vec()
        };
        if rgb.len() != w || w == 0 || row >= PICTURE_ROWS_MAX {
            return;
        }
        if self.rgb.len() < (row + 1) * w {
            self.rgb.resize((row + 1) * w, 0);
        }
        self.rgb[row * w..(row + 1) * w].copy_from_slice(&rgb);
        self.dirty = true;
    }
}

/// Saves an RGB picture as PNG named after `mode`: in Pictures/RustSDR in the home folder on the
/// desktop, as a download in the browser. Returns where it went.
fn save_png(mode: &str, rgb: &[u8], width: usize) -> Result<String, String> {
    let h = rgb.len() / (width * 3).max(1);
    let mut png = Vec::new();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut png),
        rgb,
        width as u32,
        h as u32,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| e.to_string())?;
    let stem: String = mode.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let name = format!("{stem}-{}.png", unix_now() as u64);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let dir = std::env::home_dir().ok_or("no home folder")?.join("Pictures").join("RustSDR");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(name);
        std::fs::write(&path, png).map_err(|e| e.to_string())?;
        Ok(path.display().to_string())
    }
    #[cfg(target_arch = "wasm32")]
    crate::platform::save_file(&name, &png).map(|at| at.unwrap_or(name))
}

/// Turns RGB rows 180°: the last pixel first.
fn flip_rgb(rgb: &mut [u8]) {
    rgb.reverse();
    for p in rgb.as_chunks_mut::<3>().0 {
        p.swap(0, 2);
    }
}

/// The SSTV, fax and HRIT pictures: the one picked, thumbnails of the rest, and Save PNG; what a
/// save did, for a toast.
fn pictures_view(ui: &mut egui::Ui, st: &mut DecoderState, waiting: &str) -> Option<Result<String, String>> {
    for (i, pic) in st.pics.iter_mut().enumerate() {
        if std::mem::take(&mut pic.dirty) && pic.width > 0 && !pic.rgb.is_empty() {
            let img = egui::ColorImage::from_rgb(
                [pic.width, pic.rgb.len() / (pic.width * 3)],
                &pic.rgb,
            );
            pic.tex.set(ui.ctx(), &format!("picture {i}"), &img);
        }
    }
    let sel = st.pic_sel.min(st.pics.len().saturating_sub(1));
    #[allow(unused_mut)]
    let mut saved: Option<Result<String, String>> = None;
    ui.horizontal(|ui| {
        let Some(p) = st.pics.get(sel) else {
            ui.label(RichText::new(waiting).color(theme::TEXT_DIM));
            return;
        };
        let rows = p.rgb.len() / (p.width * 3).max(1);
        let state = if p.done { "done" } else { "receiving…" };
        ui.label(RichText::new(format!("{} · {}×{rows} · {state}", p.mode, p.width)).color(theme::TEXT_DIM));
        if ui.button("Save PNG").on_hover_text("Save this picture in Pictures/RustSDR in your home folder").clicked() {
            saved = Some(save_png(&p.mode, &p.rgb, p.width));
        }
    });
    if st.pics.len() > 1 {
        ui.horizontal(|ui| {
            for (i, p) in st.pics.iter().enumerate() {
                let s = p.tex.size();
                if s.x == 0.0 {
                    continue;
                }
                if p.tex
                    .show(ui, egui::vec2(64.0 * s.x / s.y.max(1.0), 64.0), egui::Sense::click())
                    .on_hover_text(format!("{}: show this picture", p.mode))
                    .clicked()
                {
                    st.pic_sel = i;
                }
            }
        });
    }
    if let Some(p) = st.pics.get(sel).filter(|p| p.tex.size().x > 0.0) {
        let size = p.tex.size();
        let w = ui.available_width().min(size.x * 3.0);
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| p.tex.show(ui, egui::vec2(w, w * size.y / size.x), egui::Sense::hover()));
    }
    saved
}

/// Half the distance between a region's Z-Wave channels, for "all channels" centred between
/// them: Europe 868.40 / 869.85 MHz, North America 908.40 / 916.00 MHz.
fn zwave_split(centre_hz: f64) -> f64 {
    if centre_hz < 900e6 { 725e3 } else { 3.8e6 }
}

/// Decoded lines: (app time, text, event).
pub(crate) type Log = VecDeque<(f64, String, Value)>;
/// Undecoded transmissions: (app time, event).
pub(crate) type Raw = VecDeque<(f64, Value)>;

/// Decoders whose weak bursts or wide spread signals must not sit on a zero-IF radio's centre spike.
fn beside_spike(id: &str, preset: &str) -> bool {
    matches!(id, "ism" | "zwave" | "wmbus" | "ble_adv" | "remote_id" | "zigbee" | "nrf24" | "ant" | "badger_orion" | "homeauto" | "wisun" | "zigbee_subghz" | "zwave_lr" | "sigfox" | "gnss") || (id == "dect" && preset != "band")
}

/// The lowest sample rate that fits a channel `bw` wide beside the centre spike, inside the band edge.
fn rate_beside_spike(bw: f64) -> f64 {
    2.0 * (bw + crate::app::SPIKE_CLEAR_HZ)
}

/// Decoders with probes inside (`sdr_plugin_api::Probe`).
const PROBED: [&str; 4] = ["digital", "ais", "dvbt", "dab"];

/// The tabs of a running decoder's page, one view at a time.
#[derive(Default, Clone, Copy, PartialEq)]
pub(crate) enum DecTab {
    #[default]
    Table,
    Map,
    Signal,
    Send,
    Settings,
}

/// Decoders whose page has a Send tab: JS8 and FT8 answer (desktop), APRS and WSPR test signals.
fn sends(id: &str) -> bool {
    (matches!(id, "js8" | "ft8") && !cfg!(target_arch = "wasm32")) || matches!(id, "aprs" | "wspr")
}

/// Decoders whose Table lists devices by ID, with their pulses or bits in the Signal tab.
const DEVICE_LISTS: [&str; 14] = ["ism", "zwave", "wmbus", "ble_adv", "zigbee", "nrf24", "ant", "badger_orion", "homeauto", "wisun", "zigbee_subghz", "zwave_lr", "sigfox", "wifi_beacon"];

/// Station symbols another decoder puts on the map; APRS stations carry any other one.
const OWN_SYMBOLS: [&str; 12] = ["ship", "sonde", "gnss", "tetra", "stdc", "wspr", "hfdl", "beacon", "iridium", "iridium_beam", "radio", "mesh"];

/// Whether a station with `symbol` belongs to decoder `id` (for its Map tab); `None`: the decoder has no map.
fn on_its_map(id: &str, symbol: &str) -> Option<bool> {
    Some(match id {
        "ais" | "dsc" => symbol == "ship",
        "sarsat" => symbol == "beacon",
        "iridium" => symbol.starts_with("iridium"),
        "digital" => symbol == "radio",
        "lora" => symbol == "mesh" || !OWN_SYMBOLS.contains(&symbol),
        "aprs" => !OWN_SYMBOLS.contains(&symbol),
        "sonde" | "gnss" | "tetra" | "stdc" | "wspr" | "hfdl" => symbol == id,
        _ => return None,
    })
}

/// The Map tab's map: OpenStreetMap tiles (cached as the main Map caches them) and its view.
pub(crate) struct DecMap {
    tiles: walkers::HttpTiles,
    memory: walkers::MapMemory,
    framed: bool,
}

/// What a tab's decoder is doing and what it heard.
#[derive(Default)]
pub(crate) struct DecoderState {
    pub running: Option<&'static str>,
    /// The tab the decoder's page shows: what it decoded, its map, its signal, sending or settings.
    pub tab: DecTab,
    /// A Start pressed while another decoder runs: the decoder (card key) waiting for "Stop it and start".
    pub confirm: Option<&'static str>,
    /// The Map tab's own map (tiles and where it looks).
    pub map: Option<DecMap>,
    /// The probes inside the decoder are open, and their latest views by name.
    pub probes: bool,
    pub inside: BTreeMap<String, Value>,
    /// Channel of the decoder plugin, once added.
    pub channel: Option<u32>,
    /// More channels of the same decoder (Z-Wave on every European channel at once), and how
    /// many are still to be added.
    pub extra: Vec<u32>,
    pub extra_pending: usize,
    /// The VFO it follows.
    pub vfo: Option<u32>,
    /// The user unmuted the receiver while the decoder runs: hear it anyway, until the decoder stops.
    pub unmuted: bool,
    pub band: BTreeMap<&'static str, usize>,
    /// The sample rate before a decoder raised it, to go back to when a later one needs less.
    pub raised_from: Option<f64>,
    /// (app time, text) lines: JS8 messages, APRS packets.
    pub log: VecDeque<(f64, String, Value)>,
    pub devices: BTreeMap<String, Device>,
    /// The 802.15.4 decoders' network map: who exchanges frames with whom.
    pub netmap: super::netmap::NetMap,
    pub raw: VecDeque<(f64, Value)>,
    /// The decoder started last, so switching to another one clears the shared message list.
    pub last_started: Option<&'static str>,
    /// Other decoders' lists, put aside on a switch and back when that decoder starts again.
    pub aside: BTreeMap<&'static str, (Log, Raw)>,
    /// A row's "View on map" was pressed: the Map tab opens centred here.
    pub map_goto: Option<(f64, f64)>,
    /// The open "Not decoded yet" group, with its plots and AI explanation.
    pub patterns: super::pattern::Patterns,
    pub stations: BTreeMap<String, Station>,
    pub show: bool,
    /// Latest analog TV picture and the decoder's lock status.
    pub video: Option<egui::TextureHandle>,
    pub atv: Value,
    /// The last `video` event (for a snapshot), and when it came with the frame rate so far.
    pub video_last: Value,
    pub video_fps: (f64, f64),
    /// DAB: last `ensemble`, `dls` and `status` events.
    pub dab: Value,
    /// DAB slideshow: the playing station's last picture (station id, name, picture, content hash).
    pub dab_slide: Option<(u64, String, egui::TextureHandle, String)>,
    /// DRM: last `station` and `status` events.
    pub drm: Value,
    /// FreeDV: the last `freedv` status, and Mondrian's displays (`mondrian_status`).
    pub freedv: Value,
    pub mondrian: Value,
    /// Weather satellite picture per channel: (width, 8-bit gray rows); status; channel shown.
    pub wx: BTreeMap<String, (usize, Vec<u8>)>,
    /// When each of those rows came (Unix seconds), to put the picture on the map.
    pub wx_times: BTreeMap<String, Vec<f64>>,
    /// The decoder's line number of each channel's first row kept, to line channels up.
    pub wx_first: BTreeMap<String, u64>,
    pub wx_status: Value,
    /// A channel, or an RGB composite (`WX_RGB`).
    pub wx_show: Option<String>,
    pub wx_tex: super::tiles::Tiles,
    pub wx_dirty: bool,
    /// The picture is shown turned 180° (north up on a northbound pass); `None` until decided.
    pub wx_flip: Option<bool>,
    /// Last `calibration` event of the cell scanner.
    pub cal: Value,
    /// Last `lora_heard` event: packets found, damaged, unreadable headers, other networks.
    pub lora: Value,
    /// Last `vor` reading and when it came.
    pub vor: (f64, Value),
    /// NCDXF beacons found by the CW skimmer: (band index, callsign) → the weakest power step heard
    /// (0 = 100 W … 3 = 0.1 W; None when even 100 W was not clear) and when (UTC).
    pub ncdxf: BTreeMap<(usize, String), (Option<usize>, f64)>,
    /// Plugin events heard by kind: how many, and the latest (a picture's first).
    pub kinds: BTreeMap<String, (usize, Value)>,
    /// ACARS log filter: registration, flight or ICAO address.
    pub filter: String,
    /// Show the link-level/acknowledgement labels (`_d`, `Q0`, `SQ`); off, they are hidden as housekeeping.
    pub show_link_level: bool,
    /// Cubesat: the satellite name the user typed, put on each frame received.
    pub sat: String,
    /// Cubesat: the SatNOGS telemetry layout for the frames' values.
    pub satnogs: super::satnogs::Satnogs,
    /// Cubesat: the decoder follows the Doppler shift of the satellite picked in the Map itself.
    pub sat_doppler: bool,
    /// Digital voice: the latest symbol diagram (`digital_symbols`).
    pub symbols: Value,
    /// Meteor LRPT: the `.s` file the soft symbols go to while saving, and the bytes so far.
    #[cfg(not(target_arch = "wasm32"))]
    pub wx_soft: Option<(std::path::PathBuf, u64)>,
    /// RTTY text so far, and what the decoder found (speed, shift).
    pub text: String,
    pub status: String,
    /// PSK: per signal (the decoder's id), its audio frequency, mode and text so far.
    pub psk: BTreeMap<u64, (f64, String, String)>,
    /// SSTV and fax pictures, newest first, and the one shown.
    pub pics: VecDeque<Picture>,
    pub pic_sel: usize,
    /// Counts of distinct devices heard (no IDs; see `sdr_session::presence`).
    pub presence: Option<sdr_session::presence::Presence>,
    /// Tyre sensors heard together grouped into vehicles, this session only.
    pub vehicles: sdr_session::vehicles::Vehicles,
    /// Remote-control presses grouped into households, this session only.
    pub remotes: sdr_session::remotes::Remotes,
    /// Ships whose AIS position jumps impossibly far, for the GNSS interference map.
    pub ais_spoof: sdr_session::ais_spoof::Spoof,
    pub dvbt: super::dvbt::Dvbt,
    pub datv: super::datv::Datv,
    /// DAB band scan: ensembles found by sweeping Band III.
    pub dab_scan: super::dab::DabScan,
    pub dect: super::dect::Dect,
    pub sonde: super::sonde::Sonde,
    pub gsm: super::gsm::Gsm,
    /// LTE, UMTS and 5G cells found by the band scan on the GSM card.
    pub cells: super::cells::Cells,
    pub gnss: super::gnss::Gnss,
    pub tetra: super::tetra::Tetra,
    pub stdc: super::stdc::Stdc,
    pub fpv: super::fpv::Fpv,
    /// Digital voice scan list and survey.
    pub dvscan: super::dvscan::DvScan,
    /// Band scans of the decoder cards, and the FM station list ("fm").
    pub scans: BTreeMap<&'static str, super::scan::BandScan>,
    /// Digital voice: speech not played; DMR slot heard (0 = the one with the call, 3 = both).
    pub speech_off: bool,
    pub slot: u8,
    /// Digital voice: save each call as its own WAV file in the recordings folder.
    pub save_calls: bool,
    /// A repeater picked from the list (output Hz, colour code), and the colour code then heard.
    pub repeater: Option<(f64, u8)>,
    /// Start the next decoder here (Hz) instead of on its first band: the signal Identify analysed.
    pub at: Option<f64>,
    pub color_code: Option<u8>,
    /// Digital voice: follow trunked calls (`ui::trunk`).
    pub follow: bool,
    pub trunk: sdr_session::trunk::Follower,
    /// Per-second clipped-sample shares while this decoder runs, newest last, to mark the run
    /// "overloaded" (`sdr_dsp::overload`). A half-second `InputLevel` share waits in `clip_half`
    /// for its pair.
    pub clips: VecDeque<f32>,
    pub clip_half: Option<f32>,
}

const LOG_MAX: usize = 500;

/// Meteor MSU-MR RGB composites: name, and the channels (APIDs 64–69 are channels 1–6) for red,
/// green and blue. Infrared is shown as sent, as the single channels are.
pub(crate) const WX_RGB: [(&str, [&str; 3]); 2] = [("123", ["64", "65", "66"]), ("125", ["64", "65", "68"])];

/// A channel's first line and its rows.
type WxPart<'a> = (u64, &'a [u8]);

/// The lines every channel has (first, end), each channel its first line and rows `w` wide.
fn common_lines(w: usize, chans: &[(u64, &[u8])]) -> Option<(u64, u64)> {
    let (a, b) = chans.iter().fold((0, u64::MAX), |(a, b), (f, px)| (a.max(*f), b.min(f + (px.len() / w.max(1)) as u64)));
    (a < b).then_some((a, b))
}

/// An RGB picture of three channels lined up by line number, over the lines all three have:
/// its first line and the RGB rows.
fn composite(w: usize, chans: [(u64, &[u8]); 3]) -> Option<(u64, Vec<u8>)> {
    let (a, b) = common_lines(w, &chans)?;
    let mut rgb = Vec::with_capacity((b - a) as usize * w * 3);
    for l in a..b {
        let [r, g, bl] = chans.map(|(f, px)| &px[(l - f) as usize * w..][..w]);
        for x in 0..w {
            rgb.extend([r[x], g[x], bl[x]]);
        }
    }
    Some((a, rgb))
}

impl DecoderState {
    /// Feeds a half-second clipped-sample share from `InputLevel`; two halves make one per-second
    /// share kept for the overload check.
    pub(crate) fn note_clip(&mut self, share: f32) {
        match self.clip_half.take() {
            None => self.clip_half = Some(share),
            Some(first) => {
                self.clips.push_back((first + share) / 2.0);
                // shortcut: keep the last 1200 s (~20 min); drop the oldest beyond that. Lift the cap
                // if a run's whole clip history is ever needed.
                if self.clips.len() > 1200 {
                    self.clips.pop_front();
                }
            }
        }
    }

    /// Whether this run's input clipped enough to stripe pictures and lose frames, and the peak
    /// clipped-sample share.
    pub(crate) fn overload(&self) -> (bool, f32) {
        let clips: Vec<f32> = self.clips.iter().copied().collect();
        sdr_dsp::overload::overloaded(&clips)
    }

    /// The channels behind what is shown: one, or a composite's three; each its first line and rows.
    fn wx_parts(&self) -> Option<(usize, Vec<WxPart<'_>>)> {
        let c = self.wx_show.as_deref()?;
        let one = [c];
        let names = WX_RGB.iter().find(|r| r.0 == c).map_or(&one[..], |r| &r.1[..]);
        let mut w = 0;
        let parts = names
            .iter()
            .map(|n| {
                let (cw, px) = self.wx.get(*n)?;
                w = *cw;
                Some((self.wx_first.get(*n).copied().unwrap_or(0), px.as_slice()))
            })
            .collect::<Option<Vec<_>>>()?;
        (w > 0).then_some((w, parts))
    }

    /// The picture shown as RGB rows and its width, turned when `wx_flip` says so.
    fn wx_rgb(&self) -> Option<(usize, Vec<u8>)> {
        let (w, parts) = self.wx_parts()?;
        let mut rgb = match parts[..] {
            [a, b, c] => composite(w, [a, b, c])?.1,
            [(_, px)] => px[..px.len() / w * w].iter().flat_map(|&v| [v; 3]).collect(),
            _ => return None,
        };
        if self.wx_flip == Some(true) {
            flip_rgb(&mut rgb);
        }
        Some((w, rgb))
    }

    /// Brings the weather picture's texture up to date with the channel shown.
    pub(crate) fn refresh_wx(&mut self, ctx: &egui::Context) {
        if !std::mem::take(&mut self.wx_dirty) {
            return;
        }
        let Some((w, parts)) = self.wx_parts() else { return };
        let img = match parts[..] {
            [a, b, c] => composite(w, [a, b, c]).map(|(_, rgb)| egui::ColorImage::from_rgb([w, rgb.len() / 3 / w], &rgb)),
            [(_, rows)] if rows.len() >= w => Some(egui::ColorImage::from_gray([w, rows.len() / w], &rows[..rows.len() / w * w])),
            _ => None,
        };
        if let Some(img) = img {
            self.wx_tex.set(ctx, "wxsat", &img);
        }
    }

    /// The columns of the weather picture shown that are the Earth (start, end; pixels), how far
    /// the scan swings either side of straight down, and when each row came: what laying it on
    /// the map needs. `None` for a picture that is not a scan from orbit.
    pub(crate) fn wx_scan(&self) -> Option<((f32, f32), f64, &[f64])> {
        let c = self.wx_show.as_deref()?;
        let mut times = self.wx_times.get(c).map(Vec::as_slice);
        // A composite: the red channel's times over the lines it covers.
        if let (Some((_, [r, ..])), Some((w, parts))) = (WX_RGB.iter().find(|x| x.0 == c), self.wx_parts()) {
            let (a, b) = common_lines(w, &parts)?;
            let f = self.wx_first.get(*r).copied().unwrap_or(0);
            times = self.wx_times.get(*r).and_then(|t| t.get((a - f) as usize..(b - f) as usize));
        }
        let times = times?;
        let (cols, half) = match c {
            // APT: image A of the line (sync and telemetry beside it).
            "AB" => ((86.0, 995.0), 55.4),
            // Meteor MSU-MR.
            "64" | "65" | "66" | "67" | "68" | "69" | "123" | "125" => ((0.0, 1568.0), 55.37),
            // AVHRR from HRPT and AHRPT.
            "1" | "2" | "3" | "4" | "5" => ((0.0, 2048.0), 55.4),
            _ => return None,
        };
        (!times.is_empty()).then_some((cols, half, times))
    }
}

impl App {
    /// Tells what a Save PNG did.
    fn saved_toast(&mut self, saved: Option<Result<String, String>>) {
        match saved {
            Some(Ok(at)) => self.toast(format!("Saved {at}"), false),
            Some(Err(e)) => self.toast(format!("Could not save the picture: {e}"), true),
            None => {}
        }
    }

    /// The selected receiver ready for a decoder in `mode`: on `hz` (offset from the radio's
    /// centre), muted, and nothing left over from listening.
    pub(crate) fn receiver_for_decoder(&mut self, offset_hz: f64, mode: Mode, bandwidth_hz: f64) {
        let Some(c) = self.selected_channel() else { return };
        let (id, mut s) = (c.id, decoder_receiver(&c.settings));
        (s.mode, s.bandwidth_hz, s.volume) = (mode, bandwidth_hz, 0.0);
        self.send_settings(id, s);
        self.set_offset(id, offset_hz);
    }

    pub(crate) fn start_decoder(&mut self, id: &'static str) {
        let at = self.rig.dec.at.take();
        let Some(d) = def(id) else { return };
        if self.rig.dec.last_started != Some(id) {
            self.rig.dec.tab = DecTab::Table;
        }
        self.claim_radio(id);
        self.show_analysis = false;
        if self.rig.dec.running.is_some() {
            self.stop_decoder(); // the same decoder, restarted on another band
        }
        if self.rig.selected.is_none() {
            self.add_vfo(0.0);
            self.toast("Added a receiver; press Start again once it appears", false);
            return;
        }
        let band = d.band(*self.rig.dec.band.get(id).unwrap_or(&0));
        let (label, hz, preset) = (band.label.as_str(), band.hz, band.preset.as_str());
        // A channel clicked in the FPV scan list: FM video there.
        let picked = self.rig.dec.fpv.tune.take().filter(|_| id == "atv");
        let repeater = self.rig.dec.repeater.take().filter(|_| id == "digital");
        self.rig.dec.color_code = repeater.map(|r| r.1);
        let picked = picked.or(repeater.map(|r| r.0));
        let (hz, preset) = picked.map_or((hz, preset), |f| (f, "fm"));
        let hz = at.unwrap_or(hz);
        // The band's sample rate, never below what the plugin accepts.
        let need = band.sample_rate_hz.unwrap_or(0.0).max(crate::plugins::min_rate(id));
        // Room for the whole channel on one side of the centre spike, if the radio has such a rate.
        let beside = beside_spike(id, preset).then(|| rate_beside_spike(band.bandwidth_hz.unwrap_or(d.bandwidth_hz)));
        let need = need.max(beside.filter(|r| self.rig.steady_rates().iter().any(|s| s >= r)).unwrap_or(0.0));
        // Both Z-Wave channels at once need a fast radio; say so before changing anything.
        if id == "zwave" && preset == "all" && self.rig.rate < need && !self.rig.sample_rates.iter().any(|r| *r >= need) {
            self.error(format!("{label} needs a radio that runs at {:.1} MS/s or more (a HackRF does); pick a single channel instead.", need / 1e6));
            return;
        }
        if let Some(c) = self.selected_channel() {
            let (vid, mut s) = (c.id, decoder_receiver(&c.settings));
            s.mode = band.mode.as_ref().and_then(|m| serde_json::from_value(json!(m)).ok()).unwrap_or(d.mode);
            // A narrow radio hears only what its own mode lets through: the receiver's mode goes
            // to it (App::narrow_mode_sync).
            s.bandwidth_hz = band.bandwidth_hz.unwrap_or(d.bandwidth_hz);
            if plays_own_audio(id) || !self.prefs.hear_data_audio {
                s.volume = 0.0; // own-audio decoders replace it; data decoders are muted by default
            }
            self.send_settings(vid, s);
        }
        // Without 4 MS/s (an RTL-SDR), GPS L1 C/A fits in 2.048 MS/s: no faster, so no samples are
        // lost (code: config only gives a minimum rate).
        let rtl_gnss = id == "gnss" && !self.rig.sample_rates.iter().any(|r| *r >= 4e6);
        if rtl_gnss
            && let Some(r) = self.rig.steady_rates().into_iter().filter(|r| *r >= 2e6).reduce(f64::min)
            && r != self.rig.rate
        {
            self.rig.engine.send(Command::SetSampleRate { hz: r });
        }
        // Below the band's rate: the lowest rate the radio offers at or above it (one it delivers
        // without losses first), else its fastest lossless one (video and the whole DECT band ask
        // for 20 MS/s and take what the radio gives).
        let steady = self.rig.steady_rates();
        let at_least = |rates: &[f64], min: f64| rates.iter().copied().filter(|r| *r >= min * 0.999).reduce(f64::min);
        if !rtl_gnss
            && self.rig.rate < need * 0.999
            && let Some(r) = at_least(&steady, need)
                .or_else(|| at_least(&self.rig.sample_rates, need))
                .or_else(|| steady.iter().copied().reduce(f64::max))
                .filter(|r| *r > self.rig.rate)
        {
            self.rig.dec.raised_from.get_or_insert(self.rig.rate);
            self.rig.engine.send(Command::SetSampleRate { hz: r });
            self.rig.rate = r;
        } else if !rtl_gnss
            && let Some(was) = self.rig.dec.raised_from
            && let Some(r) = at_least(&steady, need.max(was)).filter(|r| *r < self.rig.rate * 0.999)
        {
            // An earlier decoder raised the rate (20 MS/s after ATV): back down to what this one needs.
            self.rig.engine.send(Command::SetSampleRate { hz: r });
            self.rig.rate = r;
            if r <= was * 1.001 {
                self.rig.dec.raised_from = None;
            }
        }
        // ADS-B: an RTL-SDR tuner's own AGC buries the short replies (an R820T on air: none of 74
        // messages); start at the top gain, as dump1090 does, and let the slow gain control step down.
        if id == "adsb"
            && self.rig.device.as_ref().is_some_and(|d| d.driver == "rtlsdr")
            && self.rig.dev_settings["gain_db"].is_null()
            && let Some(top) = self.rig.dev_settings["gains_db"].as_array().and_then(|g| g.iter().filter_map(|v| v.as_f64()).reduce(f64::max))
        {
            self.rig.dev_settings["gain_db"] = top.into();
            self.rig.engine.send(Command::SetDeviceSettings(json!({ "gain_db": top })));
        }
        // DVB-T tunes the radio itself onto the channel (the plugin needs the whole band centred).
        let dvbt = (id == "dvbt").then(|| {
            let hz = self.rig.dec.dvbt.tune.take().unwrap_or(hz);
            self.dvbt_start(hz)
        });
        // GSM only needs a 200 kHz channel; drop to ~1 MS/s so the (resampled) decode stays light
        // (code: config only gives a minimum rate).
        if id == "gsm"
            && self.rig.rate > 1.2e6
            && let Some(r) = self.rig.sample_rates.iter().copied().filter(|r| (0.6e6..=1.2e6).contains(r)).reduce(f64::max)
        {
            self.rig.engine.send(Command::SetSampleRate { hz: r });
        }
        // DAB needs 2.048 MS/s (resampled from up to 3.2) with the block in the middle (code: a rate
        // range and centre placement are more than config says).
        if id == "dab" {
            let rates = &self.rig.sample_rates;
            let ok = |r: &f64| (2.048e6..=3.2e6).contains(r);
            if !ok(&self.rig.rate)
                && let Some(r) = rates
                    .iter()
                    .copied()
                    .find(|r| *r == 2.048e6)
                    .or_else(|| rates.iter().copied().filter(ok).reduce(f64::min))
            {
                self.rig.engine.send(Command::SetSampleRate { hz: r });
            }
            self.rig.engine.send(Command::SetFrequency { hz });
            if let Some(v) = self.rig.selected {
                self.set_offset(v, 0.0);
            }
            self.rig.view.center = 0.0;
            self.rig.dec.dab = Value::Null;
            self.rig.dec.dab_slide = None;
        } else if id == "datv" {
            // The whole signal is wider than the channel filter: the radio centred on it.
            self.rig.engine.send(Command::SetFrequency { hz });
            if let Some(v) = self.rig.selected {
                self.set_offset(v, 0.0);
            }
            self.rig.view.center = 0.0;
            self.rig.dec.datv = Default::default();
        } else if (id == "dect" && preset == "band") || (id == "sonde" && matches!(preset, "all" | "scan")) {
            // The band centre in the middle of the span (every sonde: the plugin finds the carriers
            // in the whole capture).
            self.rig.engine.send(Command::SetFrequency { hz });
            if let Some(v) = self.rig.selected {
                self.set_offset(v, 0.0);
            }
            self.rig.view.center = 0.0;
        } else if id == "zwave" && preset == "all" {
            // Both of a region's channels in one view: the radio between them, one receiver on
            // each (also clear of the centre spike); its band asks for the rate that fits both.
            self.rig.engine.send(Command::SetFrequency { hz });
            if let Some(v) = self.rig.selected {
                self.set_offset(v, -zwave_split(hz));
            }
            self.rig.view.center = 0.0;
        } else if beside_spike(id, preset) {
            // Weak bursts must stay off a zero-IF radio's centre spike (code: needs the radio's rate).
            self.tune_beside_centre(hz, band.bandwidth_hz.unwrap_or(d.bandwidth_hz));
        } else if dvbt.is_none() {
            self.tune_to(hz);
        }
        if id == "drm" {
            self.rig.dec.drm = Value::Null;
        }
        let Some(c) = self.selected_channel() else {
            return;
        };
        let (vfo, offset) = (c.id, c.offset_hz);
        // The decoded frequency in the middle of the view (Z-Wave on both channels shows the pair).
        if !(id == "zwave" && preset == "all") {
            self.centre_view_on(offset);
        }
        // FT4 bands tell the FT8 plugin which mode to use; other plugins take a named preset (code:
        // each plugin names its preset differently, and older files only have `preset`).
        let label = dvbt.as_ref().and_then(|s| s["freq_hz"].as_f64()).or(picked).map_or(label.to_string(), fmt_hz);
        let settings = if let Some(s) = dvbt {
            s
        } else if matches!(id, "cellscan" | "gsm" | "sonde" | "vor") {
            json!({ "freq_hz": hz })
        } else if matches!(id, "wxsat" | "acars") {
            json!({ "mode": preset })
        } else if id == "atv" {
            self.atv_settings(preset)
        } else if id == "sstv" {
            json!({ "demod": preset })
        } else if id == "ft8" {
            let s = json!({ "mode": if preset.is_empty() { "FT8" } else { preset } });
            #[cfg(not(target_arch = "wasm32"))]
            let s = {
                let mut s = s;
                if let (Some(o), Some(calls)) = (s.as_object_mut(), self.ft8_calls().as_object()) {
                    o.extend(calls.clone());
                }
                s
            };
            s
        } else if id == "js8" {
            #[cfg(not(target_arch = "wasm32"))]
            let s = self.js8_channel_settings();
            #[cfg(target_arch = "wasm32")]
            let s = json!({});
            s
        } else if id == "digital" {
            self.speech_settings()
        } else if preset.is_empty() {
            json!({})
        } else {
            json!({ "preset": preset })
        };
        // The band's own plugin settings over those.
        let mut settings = settings;
        if let (Some(o), Some(extra)) = (settings.as_object_mut(), band.settings.as_ref().and_then(Value::as_object)) {
            o.extend(extra.clone());
        }
        // The meter and network keys the owner entered (Decryption keys tab).
        let settings = if matches!(id, "wmbus" | "zwave" | "ble_adv" | "zigbee" | "homeauto") {
            let mut s = settings;
            s["keys"] = self.key_settings(id);
            s
        } else if id == "digital" {
            // M17 stream-signature public keys the user entered (Decryption keys tab).
            let mut s = settings;
            s["m17_keys"] = json!(self.m17_keys());
            s
        } else if id == "lora" {
            // Mesh channel keys the user entered, and the carrier (it corrects a drifting clock).
            let mut s = settings;
            s["meshtastic_keys"] = json!(self.mesh_keys("meshtastic"));
            s["meshcore_keys"] = json!(self.mesh_keys("meshcore"));
            s["rf_hz"] = json!(hz);
            s
        } else if id == "ism" {
            let mut s = settings;
            s["protocols_disabled"] = json!(self.prefs.ism_off);
            s["force"] = json!(self.prefs.ism_force);
            s["min_rssi_db"] = json!(self.prefs.ism_min_rssi_db);
            // With the follower warning on, the stable salt makes a tyre sensor keep one code.
            if self.prefs.tpms_follower && !self.prefs.tpms_salt.is_empty() {
                s["tpms_salt"] = json!(self.prefs.tpms_salt);
            }
            s
        } else if id == "nrf24" {
            let mut s = settings;
            s["shockburst_len"] = json!(self.prefs.nrf24_shockburst_len);
            s
        } else if id == "iridium" {
            // Each ring alert's carrier and time, for satellite Doppler on the Position tab.
            let mut s = settings;
            (s["rf_hz"], s["unix"]) = (json!(hz), json!(unix_now()));
            s
        } else if id == "falcon9" {
            // Video goes into the recordings folder (desktop only).
            #[cfg(not(target_arch = "wasm32"))]
            let settings = match self.recordings_dir() {
                Some(d) => {
                    let mut s = settings;
                    s["ts_dir"] = json!(d.join("Falcon 9").display().to_string());
                    s
                }
                None => settings,
            };
            settings
        } else if id == "droneid" {
            // The plugin stays silent without this (Settings › Tuning).
            let mut s = settings;
            s["opt_in"] = json!(self.prefs.droneid);
            s
        } else {
            settings
        };
        // Bluetooth and 868 MHz home automation devices always get a stable salted ID (a key
        // entered on their row goes by it); ANT and nRF24 devices while devices go to Home Assistant (ui::mqtt).
        let salt = if matches!(id, "ble_adv" | "homeauto") {
            self.install_salt().map_err(|e| self.error(e)).ok()
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            let s = self.mqtt_ble_salt().filter(|_| matches!(id, "ant" | "nrf24"));
            #[cfg(target_arch = "wasm32")]
            let s = None;
            s
        };
        let settings = match salt {
            Some(salt) => {
                let mut s = settings;
                s["stable_salt"] = json!(salt);
                s
            }
            None => settings,
        };
        // The GPS almanac the user downloaded, for RS92 positions (never read in tests).
        let almanac = (id == "sonde" && self.audio_enabled).then(|| crate::platform::Store::user().read(crate::ui::sonde::GPS_ALMANAC_FILE));
        let settings = match almanac.flatten() {
            Some(sem) => {
                let mut s = settings;
                s["gps_almanac"] = json!(sem);
                s
            }
            _ => settings,
        };
        // … and the broadcast ephemerides; used only within hours of their time, so an old file
        // does no harm.
        let rinex = (id == "sonde" && self.audio_enabled).then(|| crate::platform::Store::user().read(crate::ui::sonde::GPS_RINEX_FILE));
        let settings = match rinex.flatten().filter(|t| sdr_ch_sonde::gps::NavData::from_rinex(t).is_some()) {
            Some(text) => {
                let mut s = settings;
                s["gps_rinex"] = json!(text);
                s
            }
            _ => settings,
        };
        // The Galileo E1-B codes the user downloaded (GPS card), for L1.
        #[cfg(not(target_arch = "wasm32"))]
        let settings = match crate::app::config_dir().and_then(|d| sdr_galileo::load(&d)) {
            Some(codes) if id == "gnss" && !preset.starts_with("glonass") && preset != "beidou" => {
                let mut s = settings;
                s["e1_codes"] = json!(codes);
                s
            }
            _ => settings,
        };
        let all = id == "zwave" && preset == "all";
        if all {
            self.rig.engine.send(Command::AddChannel {
                plugin: id.into(),
                offset_hz: offset + 2.0 * zwave_split(hz),
                settings: settings.clone(),
            });
        }
        self.rig.engine.send(Command::AddChannel {
            plugin: id.into(),
            offset_hz: offset,
            settings,
        });
        let st = &mut self.rig.dec;
        st.extra.clear();
        st.extra_pending = usize::from(all);
        // Another decoder's lines would mix with this one's: put them aside and bring back this
        // one's from when it last ran (restarting the same one keeps them).
        if st.last_started != Some(id) {
            let (log, raw) = st.aside.remove(id).unwrap_or_default();
            let old = (std::mem::replace(&mut st.log, log), std::mem::replace(&mut st.raw, raw));
            if let Some(prev) = st.last_started {
                st.aside.insert(prev, old);
            }
            st.patterns = Default::default();
            st.stations.clear();
        }
        st.last_started = Some(id);
        st.running = Some(id);
        st.vfo = Some(vfo);
        st.channel = None;
        // A fresh run starts its own clip history.
        st.clips.clear();
        st.clip_half = None;
        st.show = true;
        st.cal = Value::Null;
        st.lora = Value::Null;
        // A new channel hashes base identities with a new key: the old list would double up.
        if id == "dect" {
            st.dect = Default::default();
        }
        if id == "sonde" {
            st.sonde = Default::default();
        }
        if id == "gsm" {
            st.gsm = Default::default();
        }
        if id == "gnss" {
            st.gnss = Default::default();
        }
        if id == "tetra" {
            st.tetra = Default::default();
        }
        if id == "stdc" {
            st.stdc = Default::default();
        }
        // After the reset above: the scan runs with its band only.
        if id == "sonde" {
            self.sonde_scan_start(preset == "scan");
        }
        self.toast(format!("{} on {label}", d.title), false);
    }

    /// The id of a buzz/voice decoder currently decoding on the selected receiver, if any: its
    /// analog demod audio must stay muted (and the top bar must show the decoder, not "NFM").
    pub(crate) fn decoder_muting_selected(&self) -> Option<&'static str> {
        let st = &self.rig.dec;
        let id = st.running?;
        ((plays_own_audio(id) || !self.prefs.hear_data_audio)
            && self.rig.selected.is_some()
            && st.vfo == self.rig.selected)
            .then_some(id)
    }

    pub(crate) fn stop_decoder(&mut self) {
        self.trunk_stop();
        let st = &mut self.rig.dec;
        st.running = None;
        st.vfo = None;
        st.unmuted = false;
        st.sat_doppler = false;
        st.symbols = Value::Null;
        #[cfg(not(target_arch = "wasm32"))]
        {
            st.wx_soft = None;
        }
        st.extra_pending = 0;
        #[cfg(not(target_arch = "wasm32"))]
        self.js8.receiving.clear();
        for id in st.channel.take().into_iter().chain(std::mem::take(&mut st.extra)) {
            self.rig.engine.send(Command::RemoveChannel { id });
        }
    }

    pub(crate) fn on_decoder_added(&mut self, id: u32, plugin: &str) {
        let st = &mut self.rig.dec;
        if plugin == "digital" && st.trunk.voice_pending() {
            st.trunk.voice_added(id);
            return;
        }
        let mine = st.running == Some(plugin);
        if mine && st.channel.is_none() {
            st.channel = Some(id);
            st.inside.clear();
            if st.probes && PROBED.contains(&plugin) {
                self.rig.engine.send(Command::SetChannelSettings { id, settings: json!({ "probes": true }) });
            }
        } else if mine && st.extra_pending > 0 {
            st.extra_pending -= 1;
            st.extra.push(id);
        } else {
            // Left over from a decoder that was stopped before its channel appeared.
            self.rig.engine.send(Command::RemoveChannel { id });
        }
    }

    /// The followed VFO moved: move the decoder with it, and Z-Wave's second channel the same
    /// distance above it as when it started.
    pub(crate) fn on_vfo_moved(&mut self, vfo: u32, offset_hz: f64) {
        if self.rig.dec.vfo != Some(vfo) {
            return;
        }
        let far = offset_hz + 2.0 * zwave_split(self.rig.center_hz);
        // The two Z-Wave channels are alike, so which id is which does not matter.
        let moves = self.rig.dec.channel.map(|id| (id, offset_hz)).into_iter().chain(self.rig.dec.extra.iter().map(|&id| (id, far)));
        for (id, offset_hz) in moves.collect::<Vec<_>>() {
            self.rig
                .engine
                .send(Command::SetChannelOffset { id, offset_hz });
        }
    }

    /// The missing-frame mark at every offset whose free text stopped without its last frame.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn js8_missing_frames(&mut self, p: Option<&Value>) {
        let now = unix_now();
        for o in crate::ui::js8tools::missing_frames(&mut self.js8.open_text, p, now) {
            let line = js8_line(&o.p, &self.prefs.js8.mfi);
            self.rig.dec.log.push_front((self.now, line, json!({ "freq_hz": o.p["freq_hz"], "submode": o.p["submode"], "snr": o.p["snr"], "utc": o.p["utc"], "text": self.prefs.js8.mfi })));
        }
    }

    /// Where the running decoder listens, Hz.
    pub(crate) fn decoder_dial(&self) -> Option<f64> {
        self.rig.dec.vfo.and_then(|v| self.rig.channels.iter().find(|c| c.id == v)).map(|c| self.rig.center_hz + c.offset_hz)
    }

    /// A decoded event; `sid` is the device's stable ID the decoder sent with it (taken out of `p`).
    pub(crate) fn on_decoded(&mut self, kind: &str, mut p: Value, sid: Option<String>) {
        // One ACARS/VDL2/HFDL message heard by several receivers is one row: a copy only adds where.
        if matches!(kind, "acars" | "hfdl") {
            let device = self.rig.device.as_ref().map_or("This radio", |d| d.label.as_str());
            let by = format!("{device} {}", p["source"].as_str().unwrap_or(kind).to_uppercase());
            if self.acars_copies.heard(&p, &by, unix_now()) {
                return;
            }
        }
        // nRF24 channel k is 2400 + k MHz; the plugin does not know where it is tuned.
        if kind == "nrf24"
            && let Some(dial) = self.decoder_dial()
        {
            p["channel"] = json!(((dial - 2400e6) / 1e6).round().max(0.0) as u64);
        }
        if kind == "digital" {
            self.scan_heard(&p);
        }
        if kind == "digital_symbols" {
            self.rig.dec.symbols = p;
            return;
        }
        if kind == "sonde_status" {
            match p["channels"].as_array() {
                Some(ch) => self.rig.dec.sonde.channels = ch.iter().map(|c| (c["freq_mhz"].as_f64().unwrap_or(0.0), c["frames"].as_u64().unwrap_or(0))).collect(),
                None => self.sonde_status(&p),
            }
            return;
        }
        if kind == "wxsat_soft" {
            #[cfg(not(target_arch = "wasm32"))]
            self.save_wx_soft(&p);
            return;
        }
        // HFDL on several frequencies at once: which one, in kHz.
        if let (Some(ch), Some(dial)) = (p["channel_hz"].as_f64(), self.decoder_dial()) {
            p["khz"] = json!(((dial + ch) / 1e3).round());
        }
        // A skimmer spot's frequency to 0.1 kHz.
        if let (Some(f), Some(dial), "skimmer" | "ncdxf") = (p["freq_hz"].as_f64(), self.decoder_dial(), kind) {
            p["khz"] = json!(((dial + f) / 100.0).round() / 10.0);
        }
        if matches!(kind, "wmbus" | "zwave") {
            self.keys_heard(kind, &p);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "sonde" {
            self.chasemapper_send(&p);
        }
        // A sonde not heard before this run: the scan learns its channel.
        if kind == "sonde"
            && let Some(mhz) = p["freq_mhz"].as_f64()
            && p["serial"].as_str().is_some_and(|s| !s.is_empty())
            && !self.rig.dec.sonde.heard.contains_key(&super::sonde::label(&p))
        {
            super::sonde::learn(&mut self.prefs.sonde_busy, mhz, unix_now());
        }
        self.heard_event(kind, &p);
        #[cfg(not(target_arch = "wasm32"))]
        self.heardlog_note(kind, &p);
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "js8_status" {
            self.js8.receiving = p["receiving"].as_array().into_iter().flatten().filter_map(|r| r["to"].as_str().map(str::to_string)).collect();
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "js8_clock" {
            self.js8.clock = p;
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "js8_level" {
            self.js8.level = p;
            return;
        }
        // Outside the decode band limit: dropped.
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "js8" && !self.js8_filter(&p) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "js8" {
            self.js8_heard(&p);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(kind, "ft8" | "wspr") {
            self.wsjtx_heard(kind, &p);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "ft8" {
            self.bandopen_heard(&p);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "ais" {
            self.forward_ais(&p);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.log_decoded(kind, &p);
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "js8" && !crate::ui::js8call::rx_shown(&p, self.prefs.js8.rx_filter, self.prefs.tx.offset_hz) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if kind == "js8" {
            self.js8_missing_frames(Some(&p));
        }
        if kind == "ism_raw"
            && let Some((_, by)) = likely(&p["frame"], self.decoder_dial().map(|d| d + p["freq_hz"].as_f64().unwrap_or(0.0)))
            && (by == "zwave" && self.prefs.ism_hide_zwave || by == "homeauto" && self.prefs.ism_hide_homeauto)
        {
            return;
        }
        // A real (not test) survival craft device: say so once, when its row gets the warning tag.
        if kind == "ais"
            && let Some(d) = p["distress"].as_str()
            && p["distress_test"] != true
            && self.rig.dec.stations.get(&format!("ship {}", p["mmsi"])).is_none_or(|s| !s.call.starts_with('⚠'))
        {
            self.toast(format!("🚨  {d} {} is transmitting: someone may need rescue", p["mmsi"]), false);
        }
        // A decoded SAME/EAS alert (the three copies are already collapsed to one, and the
        // end-of-message is not an alert): a notice with the event name, area and valid time.
        if kind == "same"
            && let Some(text) = same_notice(&p)
        {
            self.toast(text, false);
        }
        // An ACARS/VDL2/HFDL message whose text trips an alert keyword: a notice, like the SAME path.
        if matches!(kind, "acars" | "hfdl")
            && self.prefs.acars_alerts.on
            && let Some(text) = p["text"].as_str()
            && let Some(word) = sdr_ch_acars::message::alert_keyword(text, self.prefs.acars_alerts.words.split(',').map(str::trim))
        {
            let who = p["flight"].as_str().filter(|s| !s.is_empty()).or_else(|| p["reg"].as_str().filter(|s| !s.is_empty())).unwrap_or("An aircraft");
            let notice = format!("⚠  {who} mentions \"{}\": {}", word.to_uppercase(), text.replace(['\r', '\n'], " "));
            self.toast(notice, false);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.decodewatch_check(kind, &p);
        let now = self.now;
        let st = &mut self.rig.dec;
        match kind {
            "dvbt_channel" | "dvbt_status" | "dvbt_services" => st.dvbt.on_event(kind, p),
            "datv_status" | "datv_services" | "datv_gse" => st.datv.on_event(kind, p),
            "dect_base" | "dect_occupancy" => st.dect.on_event(kind, p, now),
            "lora_heard" => st.lora = p,
            "vor" => st.vor = (now, p),
            "ais" => {
                let mmsi = p["mmsi"].as_u64().unwrap_or(0).to_string();
                let s = st
                    .stations
                    .entry(format!("ship {mmsi}"))
                    .or_insert_with(|| Station::new(mmsi.clone(), "ship", now));
                s.count += 1;
                s.seen = now;
                if let Some(d) = p["distress"].as_str() {
                    s.call = if p["distress_test"] == true { format!("{d} test ({mmsi})") } else { format!("⚠ {d} ({mmsi})") };
                } else if let Some(name) = p["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) {
                    s.call = format!("{name} ({mmsi})");
                }
                if let (Some(la), Some(lo)) = (p["lat"].as_f64(), p["lon"].as_f64()) {
                    (s.lat, s.lon) = (Some(la), Some(lo));
                    if let Ok(mmsi_n) = mmsi.parse::<u32>() {
                        let bad = st.ais_spoof.observe(&sdr_session::ais_spoof::Report { mmsi: mmsi_n, lat: la, lon: lo, now });
                        st.ais_spoof.tick(now);
                        self.gnss_cells.observe(sdr_session::gnss_cells::Kind::Ship, &mmsi, la, lo, bad, unix_now());
                    }
                }
                let mut what = Vec::new();
                if let Some(v) = p["sog_kn"].as_f64() {
                    what.push(format!("{v:.1} kn"));
                }
                if let Some(v) = p["cog_deg"].as_f64() {
                    what.push(format!("{v:.0}°"));
                }
                for k in ["nav_status", "ship_type", "destination", "aid_type"] {
                    if let Some(v) = p[k].as_str().filter(|v| !v.is_empty()) {
                        what.push(v.to_string());
                    }
                }
                if let Some(a) = p["alt_m"].as_u64() {
                    what.push(format!("SAR aircraft at {a} m"));
                }
                let met = &p["met"];
                if let (Some(w), Some(d)) = (met["wind_kn"].as_u64(), met["wind_deg"].as_u64()) {
                    what.push(format!("wind {d}° {w} kn"));
                }
                for (k, unit) in [("air_temp_c", "°C air"), ("pressure_hpa", "hPa"), ("water_level_m", "m water level"), ("wave_m", "m waves"), ("water_temp_c", "°C water")] {
                    if let Some(v) = met[k].as_f64() {
                        what.push(format!("{v} {unit}"));
                    }
                }
                if let Some(t) = p["text"].as_str() {
                    what.push(format!("\"{t}\""));
                }
                s.comment = what.join(" · ");
                let line = format!("{:<28} {}", s.call, s.comment);
                st.log.push_front((now, line, p));
            }
            "sonde" => {
                let serial = p["serial"].as_str().unwrap_or("").to_string();
                if serial.is_empty() {
                    return;
                }
                st.sonde.on_event(p.clone(), now);
                let name = super::sonde::label(&p);
                if let (Some(la), Some(lo)) = (p["lat"].as_f64(), p["lon"].as_f64()) {
                    let s = st
                        .stations
                        .entry(format!("sonde {name}"))
                        .or_insert_with(|| Station::new(name.clone(), "sonde", now));
                    (s.lat, s.lon, s.seen) = (Some(la), Some(lo), now);
                    s.count += 1;
                    let mut what = Vec::new();
                    if let Some(a) = p["alt_m"].as_f64() {
                        what.push(format!("{a:.0} m"));
                    }
                    if let Some(t) = p["temperature_c"].as_f64() {
                        what.push(format!("{t:.1} °C"));
                    }
                    s.comment = what.join(" · ");
                }
                let line = format!(
                    "{name}  frame {}  {}",
                    p["frame"].as_u64().unwrap_or(0),
                    p["alt_m"].as_f64().map_or(String::new(), |a| format!("{a:.0} m"))
                );
                st.log.push_front((now, line, p));
            }
            "gnss" => {
                st.gnss.on_event(p.clone(), now);
                // The computed fix is the user's own position: drop a single marker on the map.
                if let (Some(la), Some(lo)) = (p["fix"]["lat"].as_f64(), p["fix"]["lon"].as_f64()) {
                    self.gnss_cells.observe(sdr_session::gnss_cells::Kind::Station, "this receiver", la, lo, st.gnss.health.degraded(), unix_now());
                    let s = st.stations.entry("gnss fix".into()).or_insert_with(|| Station::new("Your position (GNSS)".into(), "gnss", now));
                    (s.lat, s.lon, s.seen) = (Some(la), Some(lo), now);
                    s.count += 1;
                    s.comment = format!(
                        "{} satellites · PDOP {}",
                        p["clock"]["n_used"].as_u64().unwrap_or(0),
                        p["clock"]["pdop"].as_f64().map_or("–".into(), |v| format!("{v:.1}"))
                    );
                }
            }
            "tetra_cell" => {
                let line = format!(
                    "cell MCC {} MNC {} CC {} LA {} AIE {}",
                    p["mcc"].as_u64().unwrap_or(0),
                    p["mnc"].as_u64().unwrap_or(0),
                    p["colour_code"].as_u64().unwrap_or(0),
                    p["la"].as_u64().unwrap_or(0),
                    if p["aie"].as_bool().unwrap_or(false) { "on" } else { "off" },
                );
                st.tetra.on_cell(p.clone());
                st.log.push_front((now, line, p));
            }
            "tetra_call" | "tetra_sds" => {
                let kind = if kind == "tetra_sds" { "tetra_sds" } else { "tetra_call" };
                let enc = if p["encrypted"].as_bool().unwrap_or(false) { " [encrypted]" } else { "" };
                let line = if kind == "tetra_sds" {
                    format!("SDS {} > {}: {}{enc}", super::tetra::ssi(&p["from_ssi"]), super::tetra::ssi(&p["to_ssi"]), p["text"].as_str().unwrap_or(""))
                } else {
                    format!("call {} {}{enc}", p["event"].as_str().unwrap_or(""), super::tetra::ssi(&p["from_ssi"]))
                };
                st.tetra.on_message(kind, p.clone(), now);
                st.log.push_front((now, line, p));
            }
            "tetra_lip" => {
                st.tetra.on_message("tetra_lip", p.clone(), now);
                if let (Some(la), Some(lo)) = (p["lat"].as_f64(), p["lon"].as_f64()) {
                    let ssi = super::tetra::ssi(&p["from_ssi"]);
                    let s = st.stations.entry(format!("tetra {ssi}")).or_insert_with(|| Station::new(ssi.clone(), "tetra", now));
                    (s.lat, s.lon, s.seen) = (Some(la), Some(lo), now);
                    s.count += 1;
                    st.log.push_front((now, format!("LIP {ssi}  {la:.4}, {lo:.4}"), p));
                }
            }
            "stdc" => {
                // EGC broadcasts and the receiver status; a circle or rectangle area goes on the map
                // at its centre or south-west corner (an area, never a vessel).
                if let (Some(la), Some(lo), Some(area)) = (p["area"]["lat"].as_f64(), p["area"]["lon"].as_f64(), super::stdc::area_text(&p)) {
                    let name = format!("{} {}", p["service"].as_str().unwrap_or("EGC"), p["message_id"]);
                    let s = st.stations.entry(format!("stdc {name}")).or_insert_with(|| Station::new(name, "stdc", now));
                    (s.lat, s.lon, s.seen, s.comment) = (Some(la), Some(lo), now, area);
                    s.count += 1;
                }
                st.stdc.on_event(p, now);
                return;
            }
            "video" => {
                if let Some(img) = video_image(&p) {
                    #[cfg(not(target_arch = "wasm32"))]
                    st.fpv.record(&img);
                    match &mut st.video {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => {
                            st.video = Some(self.ctx.load_texture(
                                "atv",
                                img,
                                egui::TextureOptions::LINEAR,
                            ))
                        }
                    }
                    let (t, fps) = &mut st.video_fps;
                    let dt = now - *t;
                    if dt > 1e-3 {
                        *fps = if dt < 2.0 { *fps + 0.3 * (1.0 / dt - *fps) } else { 0.0 };
                        *t = now;
                    }
                    st.video_last = p;
                }
                return;
            }
            "wxsat_line" => {
                if let (Some(w), Some(px)) = (
                    p["width"].as_u64(),
                    p["pixels_b64"].as_str().and_then(base64),
                ) {
                    let ch = p["channel"].as_str().unwrap_or("?").to_string();
                    let e = st.wx.entry(ch.clone()).or_insert((w as usize, Vec::new()));
                    // shortcut: keeps at most 4000 rows per channel (a full pass); older rows are dropped.
                    // shortcut: without the scan time (all but Meteor-M N2-3 and N2-4) a row's time is when it arrived, so a played-back recording maps to now.
                    let time = p["time"].as_f64().unwrap_or_else(unix_now);
                    let line = p["line"].as_u64().unwrap_or(0);
                    if px.len() == e.0 {
                        let first = st.wx_first.entry(ch.clone()).or_insert(line);
                        let times = st.wx_times.entry(ch.clone()).or_default();
                        // Lines a channel lost stay black, so the channels keep lining up.
                        let gap = line.saturating_sub(*first + times.len() as u64) as usize;
                        if gap <= 512 {
                            e.1.resize(e.1.len() + gap * e.0, 0);
                            times.resize(times.len() + gap, time);
                        }
                        e.1.extend_from_slice(&px);
                        times.push(time);
                        let cap = e.0 * 4000;
                        if e.1.len() > cap {
                            e.1.drain(..e.1.len() - cap);
                            *first += (times.len() - 4000) as u64;
                            times.drain(..times.len() - 4000);
                        }
                    }
                    st.wx_show.get_or_insert(ch);
                    st.wx_dirty = true;
                }
                return;
            }
            // An HRIT image file: a finished picture beside the SSTV ones.
            "wxsat_file" => {
                if let (Some(w), Some(px)) = (p["width"].as_u64().filter(|w| *w > 0), p["pixels_b64"].as_str().and_then(base64)) {
                    let mut pic = Picture {
                        mode: p["name"].as_str().unwrap_or("image").to_string(),
                        width: w as usize,
                        rgb: Vec::new(),
                        done: true,
                        tex: Default::default(),
                        dirty: true,
                    };
                    for (y, row) in px.chunks_exact(w as usize).enumerate() {
                        pic.put_row(y, row, true);
                    }
                    st.pics.push_front(pic);
                    st.pics.truncate(PICTURES_MAX);
                    st.pic_sel = 0;
                }
                return;
            }
            "picture" => {
                if p["status"] == "started" {
                    st.pics.push_front(Picture {
                        mode: p["mode"].as_str().unwrap_or("?").to_string(),
                        width: p["width"].as_u64().unwrap_or(0) as usize,
                        rgb: Vec::new(),
                        done: false,
                        tex: Default::default(),
                        dirty: true,
                    });
                    st.pics.truncate(PICTURES_MAX);
                    st.pic_sel = 0;
                } else if let Some(pic) = st.pics.front_mut() {
                    pic.done = true;
                }
                return;
            }
            "sstv_line" | "fax_line" => {
                if let (Some(pic), Some(row), Some(px)) = (
                    st.pics.front_mut().filter(|p| !p.done),
                    p["row"].as_u64(),
                    p["pixels_b64"].as_str().and_then(base64),
                ) {
                    pic.put_row(row as usize, &px, kind == "fax_line");
                }
                return;
            }
            "wxsat_status" => {
                st.wx_status = p;
                return;
            }
            "calibration" => {
                st.cal = p;
                return;
            }
            "gsm" => {
                st.gsm.on_cell(p, now);
                return;
            }
            "gsm_block" => {
                st.gsm.on_block(p);
                return;
            }
            "cell" => {
                let s = |k: &str| {
                    p[k].as_str()
                        .map(str::to_string)
                        .or(p[k].as_u64().map(|v| v.to_string()))
                        .unwrap_or("?".into())
                };
                let line = format!(
                    "ch {:<5} {:>+8.0} Hz  {:>+6.2} ppm  BSIC {:<3} {}-{}  LAC {}  CID {}",
                    s("arfcn"),
                    p["offset_hz"].as_f64().unwrap_or(0.0),
                    p["ppm"].as_f64().unwrap_or(0.0),
                    s("bsic"),
                    s("mcc"),
                    s("mnc"),
                    s("lac"),
                    s("cid")
                );
                st.log.push_front((now, line, p));
            }
            "atv_status" => {
                st.atv = p;
                return;
            }
            "dab_slide" => {
                // A picture that does not decode is dropped (TS 101 499), and so is a blocked one.
                let bytes = p["data_b64"].as_str().and_then(base64);
                let hash = bytes.as_deref().map(art_hash).unwrap_or_default();
                if self.prefs.blocked_art.contains(&hash) {
                    return;
                }
                if let Some(img) = bytes.and_then(|b| image::load_from_memory(&b).ok()) {
                    let rgba = img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    let img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                    let tex = self.ctx.load_texture("dab-slide", img, egui::TextureOptions::LINEAR);
                    let name = p["name"].as_str().unwrap_or("").to_string();
                    st.dab_slide = Some((p["sid"].as_u64().unwrap_or(0), name, tex, hash));
                }
                return;
            }
            "dab_ensemble" | "dab_dls" | "dab_status" | "dab_epg" => {
                st.dab[&kind[4..]] = p;
                return;
            }
            "freedv" => st.freedv = p,
            "mondrian_status" => st.mondrian = p,
            "freedv_station" => {
                let line = crate::ui::freedv::station_line(&p);
                st.log.push_front((now, line, p));
            }
            "drm_station" | "drm_status" => {
                st.drm[&kind[4..]] = p;
                return;
            }
            "ft8" => {
                // An a-priori decode is marked as WSJT-X marks it ("a1" … "a3").
                let ap = p["ap"].as_u64().filter(|a| *a > 0).map_or(String::new(), |a| format!("  a{a}"));
                let line = format!(
                    "{:>+4.0} dB  {:>4.1}  {:>5.0} Hz  {}{ap}",
                    p["snr_db"].as_f64().unwrap_or(0.0),
                    p["dt_s"].as_f64().unwrap_or(0.0),
                    p["freq_hz"].as_f64().unwrap_or(0.0),
                    p["text"].as_str().unwrap_or("")
                );
                st.log.push_front((now, line, p));
            }
            "wspr" => {
                let call = p["call"].as_str().unwrap_or("?").to_string();
                let line = format!(
                    "{:>+4.0} dB  {:>7.1} Hz  {call} {} {} dBm",
                    p["snr"].as_f64().unwrap_or(0.0),
                    p["freq_hz"].as_f64().unwrap_or(0.0),
                    p["grid"].as_str().unwrap_or(""),
                    p["dbm"].as_i64().unwrap_or(0)
                );
                let s = st
                    .stations
                    .entry(format!("wspr {call}"))
                    .or_insert_with(|| Station::new(call.clone(), "wspr", now));
                s.count += 1;
                s.seen = now;
                (s.lat, s.lon) = (p["lat"].as_f64(), p["lon"].as_f64());
                st.log.push_front((now, line, p));
            }
            "pager" => {
                // A GSC address is seven digits, leading zeros included.
                let address = match (p["protocol"].as_str(), p["address"].as_u64().unwrap_or(0)) {
                    (Some("GSC"), a) => format!("{a:07}"),
                    (_, a) => a.to_string(),
                };
                let line = format!(
                    "{:<6} {:>8}  {:<7}  {}",
                    p["protocol"].as_str().unwrap_or(""),
                    address,
                    p["kind"].as_str().unwrap_or(""),
                    p["text"]
                        .as_str()
                        .filter(|t| !t.is_empty())
                        .unwrap_or("(tone alert)")
                );
                st.log.push_front((now, line, p));
            }
            "cubesat" => {
                let mut p = p;
                p["satellite"] = st.sat.trim().into();
                let values = st.satnogs.decode(&st.sat, &mut p);
                let calls = if p["from"] == "" { String::new() } else { format!("{}>{} ", p["from"].as_str().unwrap_or(""), p["to"].as_str().unwrap_or("")) };
                let mut line = format!(
                    "{:<12} {:<10} {calls}{} bytes  {}\n{}",
                    p["satellite"].as_str().unwrap_or(""),
                    p["mode"].as_str().unwrap_or(""),
                    p["len"],
                    p["text"].as_str().unwrap_or(""),
                    p["hex"].as_str().unwrap_or("")
                );
                if let Some(v) = values {
                    line += &format!("\n{v}");
                }
                st.log.push_front((now, line, p));
            }
            "acars" => {
                let line = format!(
                    "{:<5} {}{:<8} {:<7} {:<2} {}{}",
                    p["source"].as_str().unwrap_or("").to_uppercase(),
                    p["khz"].as_f64().map_or(String::new(), |k| format!("{k:.0} kHz  ")),
                    p["reg"].as_str().unwrap_or(""),
                    p["flight"].as_str().unwrap_or(""),
                    p["label"].as_str().unwrap_or(""),
                    p["text"].as_str().unwrap_or("").replace(['\r', '\n'], " "),
                    if p["crc_ok"].as_bool() == Some(false) {
                        "  (damaged)"
                    } else {
                        ""
                    }
                );
                st.log.push_front((now, line, p));
            }
            "hfdl" => {
                // Aircraft positions (performance and frequency data) and ground stations from the
                // system table, on the map; kept for this session only.
                let gs = p["gs_id"].as_u64().unwrap_or(0);
                let mut put = |key: String, call: String, la: Option<f64>, lo: Option<f64>, what: &str| {
                    if let (Some(la), Some(lo)) = (la, lo) {
                        let s = st.stations.entry(key).or_insert_with(|| Station::new(call, "hfdl", now));
                        (s.lat, s.lon, s.seen, s.comment) = (Some(la), Some(lo), now, what.to_string());
                        s.count += 1;
                    }
                };
                let text = p["text"].as_str().unwrap_or("");
                if p["type"] == "squitter" {
                    put(format!("hfdl gs {gs}"), format!("HFDL ground station {gs}"), p["lat"].as_f64(), p["lon"].as_f64(), text);
                } else if let Some(who) = p["icao"].as_str().or(p["flight"].as_str()) {
                    let call = p["flight"].as_str().filter(|f| !f.is_empty()).unwrap_or(who).to_string();
                    put(format!("hfdl {who}"), call, p["lat"].as_f64(), p["lon"].as_f64(), text);
                }
                for g in p["stations"].as_array().into_iter().flatten() {
                    let id = g["gs_id"].as_u64().unwrap_or(0);
                    put(format!("hfdl gs {id}"), format!("HFDL ground station {id}"), g["lat"].as_f64(), g["lon"].as_f64(), "");
                }
                let khz = p["khz"].as_f64().map_or(String::new(), |k| format!("{k:.0} kHz  "));
                let line = format!("HFDL  {khz}GS {gs:<3} {}", text);
                st.log.push_front((now, line, p));
            }
            "uat" => {
                let line = format!(
                    "{:<5} {:<7} {:<8} {}",
                    p["source"].as_str().unwrap_or("UAT"),
                    p["icao"].as_str().unwrap_or(""),
                    p["callsign"].as_str().unwrap_or(""),
                    p["altitude_ft"].as_i64().map_or(String::new(), |a| format!("{a} ft"))
                );
                st.log.push_front((now, line, p));
            }
            "fisb" => {
                let line = format!(
                    "FIS-B {:<6} {:<5} {} {}",
                    p["type"].as_str().unwrap_or(""),
                    p["location"].as_str().unwrap_or(""),
                    p["report_time"].as_str().or(p["time"].as_str()).unwrap_or(""),
                    p["text"].as_str().unwrap_or("").replace(['\r', '\n'], " ")
                );
                st.log.push_front((now, line, p));
            }
            "rtty" => {
                st.text.push_str(p["text"].as_str().unwrap_or(""));
                if st.text.len() > 24_000 {
                    let cut = st.text.ceil_char_boundary(st.text.len() - 20_000);
                    st.text.drain(..cut);
                }
                st.status = format!(
                    "{} Bd · {} Hz shift{}",
                    p["baud"].as_f64().unwrap_or(0.0),
                    p["shift"].as_f64().unwrap_or(0.0),
                    if p["inverted"] == true {
                        " · inverted"
                    } else {
                        ""
                    }
                );
                return;
            }
            "psk" => {
                let line = st.psk.entry(p["ch"].as_u64().unwrap_or(0)).or_default();
                line.0 = p["freq_hz"].as_f64().unwrap_or(0.0);
                line.1 = p["mode"].as_str().unwrap_or("").into();
                line.2.push_str(p["text"].as_str().unwrap_or(""));
                if line.2.len() > 4_000 {
                    let cut = line.2.ceil_char_boundary(line.2.len() - 3_000);
                    line.2.drain(..cut);
                }
                // Ids only grow: keep the newest signals.
                while st.psk.len() > 40 {
                    st.psk.pop_first();
                }
                return;
            }
            "navtex" => {
                // Stations repeat their messages: keep the latest copy of each (selective calls all).
                let key =
                    |v: &Value| (v["station"].clone(), v["type"].clone(), v["number"].clone());
                if p["selcall"].is_null() {
                    st.log.retain(|(_, _, v)| key(v) != key(&p));
                }
                let first = p["text"].as_str().unwrap_or("").lines().next().unwrap_or("");
                let line = match p["selcall"].as_str() {
                    Some(to) => format!("To {to}  {first}"),
                    None => format!(
                        "{}{}{}  {first}",
                        p["station"].as_str().unwrap_or("?"),
                        p["type"].as_str().unwrap_or("?"),
                        p["number"].as_u64().map_or("??".into(), |n| format!("{n:02}")),
                    ),
                };
                st.log.push_front((now, line, p));
            }
            "dsc" => {
                let text = p["text"].as_str().unwrap_or("").to_string();
                if let (Some(la), Some(lo)) = (p["lat"].as_f64(), p["lon"].as_f64()) {
                    let mmsi = p["from_mmsi"].as_u64().unwrap_or(0);
                    let s = st
                        .stations
                        .entry(format!("ship {mmsi}"))
                        .or_insert_with(|| Station::new(format!("{mmsi:09}"), "ship", now));
                    (s.lat, s.lon, s.seen, s.comment) = (Some(la), Some(lo), now, text.clone());
                    s.count += 1;
                }
                st.log.push_front((now, text, p));
            }
            "sarsat" => {
                let id = p["hex_id"].as_str().unwrap_or("?").to_string();
                let fixed: u64 = p["corrected"].as_array().map_or(0, |a| a.iter().filter_map(|v| v.as_u64()).sum());
                let what = format!(
                    "{} · country {} · {}{}{}",
                    p["protocol"].as_str().unwrap_or(""),
                    p["country"],
                    if p["self_test"] == true { "self-test" } else { "ALERT" },
                    if p["bch2_ok"] == false { " · second check failed" } else { "" },
                    if fixed > 0 { format!(" · {fixed} bits corrected") } else { String::new() }
                );
                if let (Some(la), Some(lo)) = (p["lat"].as_f64(), p["lon"].as_f64()) {
                    let s = st.stations.entry(format!("beacon {id}")).or_insert_with(|| Station::new(id.clone(), "beacon", now));
                    (s.lat, s.lon, s.seen, s.comment) = (Some(la), Some(lo), now, what.clone());
                    s.count += 1;
                }
                st.log.push_front((now, format!("{id}  {what}"), p));
            }
            "iridium" => {
                let (sat, beam) = (p["sat"].as_u64().unwrap_or(0), p["beam"].as_u64().unwrap_or(0));
                let (la, lo, alt) = (p["lat"].as_f64().unwrap_or(0.0), p["lon"].as_f64().unwrap_or(0.0), p["alt_km"].as_f64().unwrap_or(0.0));
                let satellite = p["satellite"] == true;
                let pages = p["pages"].as_u64().unwrap_or(0);
                let what = if satellite { format!("satellite at {la:.2}, {lo:.2}, {alt:.0} km") } else { format!("beam centre at {la:.2}, {lo:.2}") };
                let (key, call) = if satellite {
                    (format!("iridium {sat}"), format!("Iridium {sat}"))
                } else {
                    (format!("iridium {sat} beam {beam}"), format!("Iridium {sat} beam {beam}"))
                };
                let s = st.stations.entry(key).or_insert_with(|| Station::new(call, if satellite { "iridium" } else { "iridium_beam" }, now));
                (s.lat, s.lon, s.seen, s.comment) = (Some(la), Some(lo), now, what.clone());
                s.count += 1;
                let paged = match pages {
                    0 => String::new(),
                    1 => " · paging 1 phone".into(),
                    n => format!(" · paging {n} phones"),
                };
                st.log.push_front((now, format!("Sat {sat:3}  beam {beam:2}  {what}{paged}"), p));
            }
            "dtmf" => st.log.push_front((
                now,
                format!("DTMF      {}", p["digits"].as_str().unwrap_or("")),
                p,
            )),
            "selcall" => {
                let line = format!(
                    "{:<9} {}",
                    p["standard"].as_str().unwrap_or(""),
                    p["code"].as_str().unwrap_or("")
                );
                st.log.push_front((now, line, p));
            }
            "timesig" => st.log.push_front((now, p["text"].as_str().unwrap_or("").into(), p)),
            "twotone" => {
                let line = format!("Two-tone  {}", p["text"].as_str().unwrap_or(""));
                st.log.push_front((now, line, p));
            }
            "mdc1200" => {
                let s = |k: &str| p[k].as_str().unwrap_or("");
                let mut line = format!("MDC1200   unit {}  {}", s("unit"), s("meaning"));
                if let Some(n) = p["number"].as_u64() {
                    line += &format!(" {n}");
                }
                if p["from"].is_string() {
                    line += &format!("  from {}", s("from"));
                }
                st.log.push_front((now, line, p));
            }
            "falcon9" => {
                let line = match p["type"].as_str() {
                    Some("video") => format!("Video saved to {}", p["file"].as_str().unwrap_or("")),
                    _ => format!("GPS  {}", p["text"].as_str().unwrap_or("")),
                };
                st.log.push_front((now, line, p));
            }
            "fleetsync" => {
                let s = |k: &str| p[k].as_str().unwrap_or("");
                let mut line = format!("{:<12} {} ➡ {}  {}", s("version"), s("from"), s("to"), s("kind"));
                if let Some(n) = p["status"].as_u64() {
                    line += &format!(" {n}");
                }
                if p["ptt"].is_string() {
                    line += &format!(" ({})", s("ptt"));
                }
                st.log.push_front((now, line, p));
            }
            "skimmer" => {
                let speed = p["wpm"].as_f64().map_or_else(|| format!("{} Bd", p["baud"].as_f64().unwrap_or(0.0)), |w| format!("{w} wpm"));
                let line = format!(
                    "{:<4} {:>9}  {:<10} {:<8} {}",
                    p["mode"].as_str().unwrap_or(""),
                    p["khz"].as_f64().map_or_else(|| format!("{:+.0} Hz", p["freq_hz"].as_f64().unwrap_or(0.0)), |k| format!("{k:.1} kHz")),
                    p["call"].as_str().unwrap_or(""),
                    speed,
                    p["text"].as_str().unwrap_or("")
                );
                st.log.push_front((now, line, p));
            }
            "ncdxf" => {
                let call = p["call"].as_str().unwrap_or("").to_string();
                let heard: Vec<String> = sdr_dsp::ncdxf::STEPS_W.iter().zip(p["steps"].as_array().into_iter().flatten()).filter(|(_, on)| on.as_bool() == Some(true)).map(|(w, _)| format!("{w} W")).collect();
                let line = format!("NCDXF {:>9}  {call:<8} heard at {}  (fit {:.2})", p["khz"].as_f64().map_or_else(|| format!("{:+.0} Hz", p["freq_hz"].as_f64().unwrap_or(0.0)), |k| format!("{k:.1} kHz")), if heard.is_empty() { "—".into() } else { heard.join(", ") }, p["score"].as_f64().unwrap_or(0.0));
                // On a beacon frequency: the band's row of the chart keeps the weakest step heard.
                if let Some(band) = p["khz"].as_f64().and_then(|k| sdr_dsp::ncdxf::band_of(k * 1e3)) {
                    let weakest = p["weakest_w"].as_f64().and_then(|w| sdr_dsp::ncdxf::STEPS_W.iter().position(|s| *s == w));
                    let e = st.ncdxf.entry((band, call)).or_insert((weakest, 0.0));
                    e.0 = e.0.max(weakest);
                    e.1 = p["slot_utc"].as_f64().unwrap_or(0.0);
                }
                st.log.push_front((now, line, p));
            }
            "eot" => {
                let line = format!(
                    "EOT unit {}  {} psi  {}  marker light {}  battery {}",
                    p["unit"].as_u64().unwrap_or(0),
                    p["pressure_psi"].as_u64().unwrap_or(0),
                    if p["motion"] == true { "moving" } else { "standing" },
                    if p["marker_light"] == true { "on" } else { "off" },
                    p["battery"].as_str().unwrap_or("")
                );
                st.log.push_front((now, line, p));
            }
            "digital" => {
                // Positions (GPS LC, LRRP, NMEA, YSF and D-Star GPS) on the map, by radio ID or callsign; kept for this session only.
                let src = p["src_call"].as_str().map(str::to_string).or_else(|| p["src"].as_u64().map(|s| s.to_string()));
                if let (Some(la), Some(lo), Some(src)) = (p["gps"]["lat"].as_f64(), p["gps"]["lon"].as_f64(), src) {
                    let proto = p["protocol"].as_str().unwrap_or("");
                    let s = st.stations.entry(format!("radio {proto} {src}")).or_insert_with(|| Station::new(format!("{proto} {src}"), "radio", now));
                    (s.lat, s.lon, s.seen) = (Some(la), Some(lo), now);
                    s.count += 1;
                }
                // One row per call: later events of the same call update it.
                let ongoing = |q: &Value| {
                    matches!(q["kind"].as_str(), Some("voice_start" | "voice"))
                        && ["protocol", "slot", "src", "dst", "src_call", "dst_call"]
                            .iter()
                            .all(|k| q[k] == p[k])
                };
                let row = matches!(p["kind"].as_str(), Some("voice" | "voice_end"))
                    .then(|| st.log.iter_mut().take(20).find(|(_, _, q)| ongoing(q)))
                    .flatten();
                match row {
                    Some(r) => {
                        let mut merged = r.2.clone();
                        for (k, v) in p.as_object().into_iter().flatten() {
                            merged[k] = v.clone();
                        }
                        r.2 = merged;
                    }
                    None => st.log.push_front((now, String::new(), p)),
                }
            }
            "js8" => {
                // Directed messages as JS8Call shows them (`W9XYZ: K1ABC MSG HELLO ♢`), free text as sent.
                let text = serde_json::from_value::<sdr_ch_js8::js8::directed::Record>(p["record"].clone())
                    .map_or_else(|_| p["text"].as_str().unwrap_or("").to_string(), |r| r.display());
                #[cfg(not(target_arch = "wasm32"))]
                let eot = self.prefs.js8.eot.as_str();
                // The font has no ♢ (end of transmission).
                #[cfg(target_arch = "wasm32")]
                let eot = "♦";
                st.log.push_front((now, js8_line(&p, &text.replace(sdr_ch_js8::js8::message::EOT, eot)), p));
            }
            "ism" | "zwave" | "wmbus" | "ble_adv" | "zigbee" | "nrf24" | "ant" | "badger_orion" | "homeauto" | "wisun" | "zigbee_subghz" | "zwave_lr" | "sigfox" | "wifi_beacon" => {
                // Frames that failed their check name nothing reliably.
                if p["crc_ok"] == false {
                    return;
                }
                let key = format!(
                    "{} {}",
                    p["protocol"].as_str().unwrap_or("?"),
                    p["id"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| p["id"].to_string())
                );
                let d = st.devices.entry(key).or_insert_with(|| Device {
                    kind: kind.to_string(),
                    protocol: p["protocol"].as_str().unwrap_or("?").to_string(),
                    id: p["id"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| p["id"].to_string()),
                    last: Value::Null,
                    count: 0,
                    seen: now,
                    sid: None,
                });
                if sid.is_some() {
                    d.sid = sid;
                }
                if matches!(kind, "zigbee" | "zigbee_subghz" | "wisun") {
                    st.netmap.add(kind, &p);
                }
                d.count += 1;
                d.seen = now;
                d.last = p;
                // Own-device tally: a device the user marked records the local hour it was heard, so
                // the "what your own devices give away" panel shows its pattern over time.
                if OWN_KINDS.contains(&kind) {
                    own_heard(&mut self.prefs.own_devices, &format!("{} {} {}", kind, d.protocol, d.id), now);
                }
                // A busy band overnight: keep the 2000 heard most recently.
                if st.devices.len() > 2000
                    && let Some(old) = st.devices.iter().min_by(|a, b| a.1.seen.total_cmp(&b.1.seen)).map(|(k, _)| k.clone())
                {
                    st.devices.remove(&old);
                }
            }
            "ism_raw" => {
                st.raw.push_front((now, p));
                st.raw.truncate(300);
            }
            "aprs" => {
                let from = p["from"].as_str().unwrap_or("?").to_string();
                let values = aprs_values(&p);
                let text = match (p["message"].is_object(), p["status"].as_str()) {
                    (true, _) => format!(
                        "> {}: {}",
                        p["message"]["to"].as_str().unwrap_or(""),
                        p["message"]["text"].as_str().unwrap_or("")
                    ),
                    (_, Some(s)) => s.to_string(),
                    _ if !values.is_empty() => {
                        [values.as_str(), p["comment"].as_str().unwrap_or("")].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("  ")
                    }
                    _ => p["comment"]
                        .as_str()
                        .filter(|c| !c.is_empty())
                        .unwrap_or(p["info"].as_str().unwrap_or(""))
                        .to_string(),
                };
                let s = st.stations.entry(from.clone()).or_insert_with(|| Station::new(from.clone(), "", now));
                s.count += 1;
                s.seen = now;
                if let (Some(la), Some(lo)) =
                    (p["position"]["lat"].as_f64(), p["position"]["lon"].as_f64())
                {
                    (s.lat, s.lon) = (Some(la), Some(lo));
                }
                if let Some(sym) = p["symbol"].as_array() {
                    s.symbol = sym.iter().filter_map(|c| c.as_str()).collect();
                }
                if !text.is_empty() {
                    s.comment = text.clone();
                }
                st.log.push_front((now, format!("{from:<10} {text}"), p));
            }
            "mesh" => {
                // A MeshCore message names no sender until it is read: it is listed, not counted as a station.
                let sender = p["from"].as_str().map(str::to_string).or_else(|| p["from"].as_u64().map(|n| n.to_string()));
                let from = sender.clone().unwrap_or_else(|| "?".into());
                let name = p["name"]
                    .as_str()
                    .filter(|n| !n.is_empty())
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default();
                let what = p["text"]
                    .as_str()
                    .map(|t| format!("“{t}”"))
                    .unwrap_or_else(|| mesh_unreadable(&p).unwrap_or_else(|| p["kind"].as_str().unwrap_or("?").to_string()));
                let to = p["to"].as_str().map_or_else(|| p.get("channel").and_then(|c| c.as_str()).unwrap_or("?").to_string(), str::to_string);
                let line = format!("{} {from}{name} > {to}: {what}", p["network"].as_str().unwrap_or(""));
                let Some(from) = sender else {
                    st.log.push_front((now, line, p));
                    st.log.truncate(LOG_MAX);
                    return;
                };
                let s = st.stations.entry(from.clone()).or_insert_with(|| Station::new(format!("{from}{name}"), "mesh", now));
                s.count += 1;
                s.seen = now;
                if let (Some(la), Some(lo)) = (p["lat"].as_f64(), p["lon"].as_f64()) {
                    (s.lat, s.lon) = (Some(la), Some(lo));
                }
                s.comment = what;
                st.log.push_front((now, line, p));
            }
            "lora" => {
                // Raw packets are only listed when nothing above understood them.
                if p["crc_ok"].as_bool() == Some(true) {
                    st.raw.push_front((now, p));
                    st.raw.truncate(50);
                }
                return;
            }
            _ => return,
        }
        st.log.truncate(LOG_MAX);
        while st.stations.len() > STATIONS_MAX {
            let oldest = st.stations.iter().min_by(|a, b| a.1.seen.total_cmp(&b.1.seen)).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                st.stations.remove(&k);
            }
        }
    }

    /// Broadcasts one sonde fix as a Chasemapper/horus_udp PAYLOAD_SUMMARY on UDP 55672 (off by
    /// default; position output stays off until the user opts in). Unknown speed/heading are sent
    /// as -1, the horus_udp convention. Best-effort: a send that fails is dropped silently.
    #[cfg(not(target_arch = "wasm32"))]
    fn chasemapper_send(&self, p: &Value) {
        if !self.prefs.chasemapper {
            return;
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let Some(msg) = payload_summary(p, secs) else {
            return; // no fix (e.g. an encrypted sonde): nothing to map
        };
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
            let _ = sock.set_broadcast(true);
            let _ = sock.send_to(msg.to_string().as_bytes(), "255.255.255.255:55672");
        }
    }

    /// Cards for the channel decoders in the Decode tab.
    /// One catalogue decoder's card (the Decode list sorts these with the other cards by title).
    /// The band a decoder listens on, as a menu; picking another while it runs retunes the radio.
    pub(crate) fn band_picker(&mut self, ui: &mut egui::Ui, d: &'static DecoderDef) {
        let on = self.rig.dec.running == Some(d.id);
        let mut band = *self.rig.dec.band.get(d.id).unwrap_or(&0);
        egui::ComboBox::from_id_salt(("band", d.id))
            .width(ui.available_width().clamp(120.0, 320.0))
            .truncate()
            .selected_text(d.bands().get(band).map_or("", |b| b.0))
            .show_ui(ui, |ui| {
                for (i, (label, _, why, _)) in d.bands().iter().enumerate() {
                    ui.selectable_value(&mut band, i, *label).on_hover_text(*why);
                }
            })
            .response
            .on_hover_text("Which frequency to listen on. Changing it while running retunes the radio.");
        if band != *self.rig.dec.band.get(d.id).unwrap_or(&0) {
            self.rig.dec.band.insert(d.id, band);
            if on {
                self.start_decoder(d.id);
            }
        }
    }

    /// What a running decoder has so far, in words: "4 devices heard", "6 satellites", "Following TG 9".
    pub(crate) fn decoder_count(&self, d: &DecoderDef) -> String {
        if self.rig.dec.scans.get(d.id).is_some_and(|s| s.scan_stop().is_some()) {
            return "Scanning the bands…".into();
        }
        let st = &self.rig.dec;
        match d.id {
            id if DEVICE_LISTS.contains(&id) && id != "nrf24" => format!("{} heard", plural(st.devices.values().filter(|x| x.kind == id).count(), "device")),
            "nrf24" => {
                let devs: Vec<&Device> = st.devices.values().filter(|x| x.kind == "nrf24").collect();
                let busy: std::collections::BTreeSet<u64> = devs.iter().filter_map(|x| x.last["channel"].as_u64()).collect();
                let busy: Vec<String> = busy.iter().map(u64::to_string).collect();
                format!("{} heard · busy channels: {}", plural(devs.len(), "device"), if busy.is_empty() { "none yet".into() } else { busy.join(", ") })
            }
            "aprs" => format!("{} heard", plural(st.stations.len(), "station")),
            "remote_id" | "droneid" => format!("{} heard", plural(self.drones.list.len(), "drone")),
            "dect" => format!("{} heard", plural(st.dect.bases.len(), "base station")),
            "gnss" => plural(st.gnss.snapshot.as_ref().and_then(|s| s["svs"].as_array().map(Vec::len)).unwrap_or(0), "satellite"),
            "lora" => format!("{} nodes · {} messages", st.stations.len(), st.log.len()),
            "vor" => vor_line(&st.vor.1),
            "rtty" => format!("{} characters", st.text.len()),
            "psk" => format!("{} signals", st.psk.len()),
            "sstv" => format!("{} pictures", st.pics.len()),
            "dab" => format!("{} stations", st.dab["ensemble"]["services"].as_array().map_or(0, Vec::len)),
            "freedv" => crate::ui::freedv::summary(&st.freedv),
            "drm" => st.drm["station"]["label"].as_str().filter(|s| !s.is_empty()).map_or_else(|| "searching…".into(), |l| l.to_string()),
            "dvbt" => format!("{} multiplexes found", st.dvbt.found.values().filter(|p| p["kind"] != "none").count()),
            "digital" if st.follow && st.trunk.call.is_some() => {
                let (g, ..) = st.trunk.call.as_ref().expect("checked");
                format!("Following {}{}", if g.call == "group" { "TG " } else { "" }, g.dst)
            }
            _ => match st.log.len() {
                1 => "1 message".into(),
                n => format!("{n} messages"),
            },
        }
    }

    /// The running decoder's Settings tab: its options, band scan, protocol lists and daily log
    /// (the band, Start and Stop sit in the page's header).
    pub(crate) fn decoder_settings(&mut self, ui: &mut egui::Ui, d: &'static DecoderDef) {
        let hw = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        let on = self.rig.dec.running == Some(d.id);
        if let Some((_, name, g)) = sdr_ch_flow::decoder_graphs().into_iter().find(|g| g.0 == d.id)
            && ui.small_button("🔀 Open as flowgraph").on_hover_text(format!("This decoder's signal processing as blocks in the Flowgraph tab ({name}), ending in its protocol block")).clicked()
        {
            self.flow.load(g);
            self.go_to("flow");
        }
        #[cfg(not(target_arch = "wasm32"))]
        if d.id == "js8" {
            self.js8_filters_ui(ui);
            self.js8_tools_ui(ui);
        }
        if d.id == "nrf24" {
            self.shockburst_control(ui);
        }
        if d.id == "digital" {
            self.speech_controls(ui);
            self.directory_controls(ui);
            self.trunk_controls(ui);
        }
        if on && d.id == "cellscan" {
            self.calibration_line(ui);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if on && d.id == "gnss" {
            self.galileo_codes(ui, true);
        }
        ui.add_space(6.0);
        if d.id == "dvbt" {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.dvbt_card(ui, hw);
            });
            ui.add_space(6.0);
        }
        if d.id == "dab" {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.dab_card(ui, hw);
            });
            ui.add_space(6.0);
        }
        if d.id == "gsm" {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.cells_card(ui, hw);
            });
            ui.add_space(6.0);
        }
        if d.id == "remote_id" {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.drones_card(ui);
            });
            ui.add_space(6.0);
        }
        if d.id == "atv" {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.fpv_card(ui, hw);
            });
            ui.add_space(6.0);
        }
        if d.id == "digital" {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.dvscan_body(ui, hw);
            });
            ui.add_space(6.0);
        }
        if d.id == "wxsat" {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.wx_passes_card(ui);
            });
            ui.add_space(6.0);
        }
        if super::scan::BAND_SCANS.iter().any(|s| s.0 == d.id) {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.band_scan_card(ui, d.id, hw);
            });
            ui.add_space(6.0);
        }
        // Before the decoder runs (when it runs, its Table has the same list): which sondes are up.
        if d.id == "sonde" && self.rig.dec.running != Some("sonde") {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.sonde_nearby(ui);
            });
            ui.add_space(6.0);
        }
        if d.id == "ism" {
            if theme::fold(ui, "Which devices", "Hide Z-Wave or home automation, decode one protocol only, leave out weak bursts, or switch protocols off") {
                self.ism_protocols_card(ui);
            }
            self.presence_card(ui);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if d.id == "ais" && theme::fold(ui, "Chart plotter", "Send the ships to OpenCPN or another chart plotter") {
            self.nmea_card(ui);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if theme::fold(ui, "Daily log", "Keep every decode in a file per decoder and day") {
            self.decode_log_card(ui);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if theme::fold(ui, "Heard log", "A row per decode (call or id, mode, band, time, receiver); export as ADIF, CSV or the SOTA SWL CSV") {
            self.heardlog_card(ui);
        }
    }

    pub(crate) fn speech_settings(&self) -> Value {
        let rules: Vec<_> = self.prefs.talkgroups.iter().filter(|e| e.priority > 0 || e.lockout).collect();
        let d = &self.rig.dec;
        // The feeding receiver's squelch gates the frame search too (none: always searched).
        let squelch = d.vfo.or(self.rig.selected).and_then(|v| self.rig.channels.iter().find(|c| c.id == v)).and_then(|c| c.settings.squelch_db);
        json!({ "voice": !d.speech_off, "slot": d.slot, "rules": rules, "color_code": d.color_code, "protocol": self.scan_protocol(), "wav_dir": self.call_wav_dir(), "squelch_db": squelch })
    }

    /// Where each digital voice call is saved as WAV, when the card asks for it (desktop only).
    pub(crate) fn call_wav_dir(&self) -> Option<String> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.rig.dec.save_calls {
            return self.recordings_dir().map(|d| d.join("Calls").display().to_string());
        }
        None
    }

    /// Tells the running cubesat decoder to follow the Map satellite's Doppler shift itself (or to
    /// stop): its TLE, your location and the downlink it is tuned to.
    fn send_cubesat_doppler(&mut self) {
        let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("cubesat")) else { return };
        let mut doppler = Value::Null;
        if self.rig.dec.sat_doppler {
            let hz = self.selected_channel().map(|c| self.rig.center_hz + c.offset_hz);
            match (self.sat_tle(), self.prefs.location, hz) {
                (Some(tle), Some((lat, lon)), Some(hz)) => doppler = json!({ "tle": tle, "lat": lat, "lon": lon, "hz": hz, "unix": unix_now() }),
                _ => {
                    self.rig.dec.sat_doppler = false;
                    self.toast("Pick a satellite in the Map's Satellites view and set your location first.", true);
                }
            }
        }
        self.rig.engine.send(Command::SetChannelSettings { id, settings: json!({ "doppler": doppler }) });
    }

    /// Meteor LRPT soft symbols, appended to the `.s` file while saving.
    #[cfg(not(target_arch = "wasm32"))]
    fn save_wx_soft(&mut self, p: &Value) {
        use std::io::Write;
        let (Some((path, n)), Some(data)) = (&mut self.rig.dec.wx_soft, p["data_b64"].as_str().and_then(base64)) else { return };
        let r = std::fs::OpenOptions::new().append(true).open(&*path).and_then(|mut f| f.write_all(&data));
        match r {
            Ok(()) => *n += data.len() as u64,
            Err(e) => {
                let msg = format!("Could not write {}: {e}", path.display());
                self.toggle_wx_soft();
                self.toast(msg, true);
            }
        }
    }

    /// Starts or stops saving LRPT soft symbols to a new `.s` file in the recordings folder.
    #[cfg(not(target_arch = "wasm32"))]
    fn toggle_wx_soft(&mut self) {
        let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("wxsat")) else { return };
        let on = self.rig.dec.wx_soft.is_none();
        if on {
            let Some(dir) = self.recordings_dir() else { return self.toast("No home folder to save in", true) };
            let path = dir.join(format!("rustsdr_{}_{:.0}Hz_lrpt.s", unix_now() as u64, self.decoder_dial().unwrap_or(0.0)));
            if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::File::create(&path)) {
                return self.toast(format!("Could not create {}: {e}", path.display()), true);
            }
            self.rig.dec.wx_soft = Some((path, 0));
        } else {
            self.rig.dec.wx_soft = None;
        }
        self.rig.engine.send(Command::SetChannelSettings { id, settings: json!({ "soft_out": on }) });
    }

    /// Sends the speech settings (directory rules included) to the running digital decoder.
    pub(crate) fn resend_speech(&mut self) {
        if let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("digital")) {
            let settings = self.speech_settings();
            self.rig.engine.send(Command::SetChannelSettings { id, settings });
        }
    }

    /// The probes inside a decoder (DVB-T's and DAB's constellations, the eyes of AIS and DMR),
    /// drawn as the Flowgraph tab draws its probes. Off, the decoder skips them.
    fn probes_inside(&mut self, ui: &mut egui::Ui, id: &'static str, on: bool) {
        let mut open = self.rig.dec.probes;
        let hint = "See inside the decoder: the constellation of DVB-T's cells and DAB's symbols, the eye of AIS and of DMR's four levels, as flowgraph probes show them";
        if ui.checkbox(&mut open, "🔬 Probes inside").on_hover_text(hint).changed() {
            self.rig.dec.probes = open;
            self.rig.dec.inside.clear();
            if let Some(ch) = self.rig.dec.channel.filter(|_| on) {
                self.rig.engine.send(Command::SetChannelSettings { id: ch, settings: json!({ "probes": open }) });
            }
        }
        if !open || !on || self.rig.dec.running != Some(id) {
            return;
        }
        if self.rig.dec.inside.is_empty() {
            ui.label(RichText::new("Waiting for a signal…").small().color(theme::TEXT_DIM));
        }
        for (name, v) in &self.rig.dec.inside {
            ui.label(RichText::new(name).small().color(theme::TEXT_DIM));
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(220.0), 120.0), egui::Sense::hover());
            super::flow::draw_probe(&ui.painter_at(rect), rect, Some(v));
        }
    }

    /// The nRF24 card: the payload length of old ShockBurst links (no length in the frame).
    fn shockburst_control(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Old ShockBurst payload").small());
            let r = ui
                .add(egui::DragValue::new(&mut self.prefs.nrf24_shockburst_len).range(0..=32).suffix(" bytes"))
                .on_hover_text("Older links send no length: set the payload length their firmware uses. 0 = only Enhanced ShockBurst, which sends its length.");
            if r.changed()
                && let Some(id) = self.rig.dec.channel.filter(|_| self.rig.dec.running == Some("nrf24"))
            {
                let settings = json!({ "shockburst_len": self.prefs.nrf24_shockburst_len });
                self.rig.engine.send(Command::SetChannelSettings { id, settings });
            }
        });
    }

    /// Digital voice: speech on/off and which DMR time slot to hear.
    fn speech_controls(&mut self, ui: &mut egui::Ui) {
        let st = &mut self.rig.dec;
        let before = (st.speech_off, st.slot, st.color_code, st.save_calls);
        ui.horizontal(|ui| {
            let mut on = !st.speech_off;
            ui.checkbox(&mut on, "Play speech")
                .on_hover_text("Decode the voice and play it. Encrypted calls stay silent.");
            st.speech_off = !on;
            ui.add_enabled_ui(on, |ui| {
                ui.label(RichText::new("DMR slot").small().color(theme::TEXT_DIM));
                for (v, label, tip) in [
                    (0, "Current call", "The time slot whose call started first"),
                    (1, "1", "Time slot 1 only"),
                    (2, "2", "Time slot 2 only"),
                    (3, "Both", "Both time slots mixed"),
                ] {
                    ui.selectable_value(&mut st.slot, v, label).on_hover_text(tip);
                }
            });
        });
        // Digital squelch: play only DMR calls on one colour code (one repeater/network).
        ui.horizontal(|ui| {
            let mut only = st.color_code.is_some();
            if ui
                .checkbox(&mut only, "Only colour code")
                .on_hover_text("Digital squelch for DMR: play only calls on this colour code, so you hear one repeater or network and not others sharing the channel. Calls on another colour code stay silent; other protocols are unaffected.")
                .changed()
            {
                st.color_code = only.then_some(1);
            }
            if let Some(cc) = &mut st.color_code {
                ui.add(egui::DragValue::new(cc).range(0..=15));
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        ui.add_enabled_ui(!st.speech_off, |ui| {
            ui.checkbox(&mut st.save_calls, "Save each call as WAV")
                .on_hover_text("Every call with speech becomes its own WAV file in the Calls folder of the recordings folder, named after its start time (UTC), protocol, slot, talkgroup and caller. Encrypted and locked-out calls are not saved.");
        });
        if (st.speech_off, st.slot, st.color_code, st.save_calls) != before {
            self.resend_speech();
        }
    }

    /// Feeds a decoded event to the presence counter, which keeps only counts.
    pub(crate) fn presence_observe(&mut self, kind: &str, payload: &Value) {
        let now = unix_now() as u64;
        self.rig
            .dec
            .presence
            .get_or_insert_with(|| {
                Presence::new(
                    now,
                    Box::new(|| {
                        let mut salt = [0; 32];
                        getrandom::fill(&mut salt).expect("no random source");
                        salt
                    }),
                )
            })
            .observe(now, kind, payload);
    }

    /// A tyre-sensor decode: feed it to the vehicle grouping (sensors heard together are one car),
    /// and, when the follower warning is on, record where it was heard. The decoder uses a stable
    /// hash for the ID only while the follower warning is on, so these records match across sessions.
    pub(crate) fn vehicles_observe(&mut self, payload: &Value) {
        if let (Some(proto), Some(id)) = (payload["protocol"].as_str(), payload["id"].as_str())
            && proto.starts_with("tpms_")
            && !id.is_empty()
        {
            self.rig.dec.vehicles.heard(id, self.now);
            if self.prefs.tpms_follower
                && let Some((lat, lon)) = self.prefs.location
            {
                let keep = self.prefs.tpms_follower_days as f64 * 86_400.0;
                self.prefs.followers.record(id, sdr_session::followers::cell(lat, lon), unix_now(), keep);
            }
        }
    }

    /// A sub-GHz decode: feed non-sensor OOK IDs to the remote-control grouping. A button fob sends a
    /// burst of repeats on a press (unlike a periodic sensor), so bursts become presses and remotes
    /// pressed around the same times group into households.
    pub(crate) fn remotes_observe(&mut self, payload: &Value) {
        if let (Some(proto), Some(id)) = (payload["protocol"].as_str(), payload["id"].as_str())
            && !id.is_empty()
            && !proto.starts_with("tpms_")
            && payload["values"].as_object().is_none_or(|v| v.is_empty())
        {
            let hour = chrono::Timelike::hour(&crate::platform::local(unix_now())) as u8;
            self.rig.dec.remotes.heard(id, self.now, hour);
        }
    }

    /// Distinct devices per kind this minute and hour, and one bar per minute of the last hour.
    fn presence_card(&mut self, ui: &mut egui::Ui) {
        const RULES: &str = "Counts distinct devices from the IDs the running decoders hear: 433/868 MHz sensors and remotes, AIS ships, ADS-B aircraft.\n\nEach ID is hashed with a random salt that lives only in memory and is replaced at every UTC midnight, so a device cannot be linked from one day to the next. The hashes are kept only for the current minute, hour and day, and dropped when those roll over. Only counts are shown: no ID or hash is stored, exported, sent or displayed, and no single device can be followed.";
        let now = unix_now() as u64;
        if !theme::fold(ui, "Presence counter", RULES) {
            return;
        }
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new("How many devices are around, never which: IDs are hashed with a salt that changes daily, and only counts are kept.").small().color(theme::TEXT_DIM)).wrap())
                .on_hover_text(RULES);
            let Some(p) = self.rig.dec.presence.as_mut() else {
                return;
            };
            let c = p.counts(now);
            egui::Grid::new("presence").num_columns(3).spacing([16.0, 2.0]).show(ui, |ui| {
                ui.label("");
                ui.label(RichText::new("minute").small().color(theme::TEXT_DIM));
                ui.label(RichText::new("hour").small().color(theme::TEXT_DIM));
                ui.end_row();
                for k in Kind::ALL {
                    ui.label(k.label());
                    ui.label(c.minute[k as usize].to_string());
                    ui.label(c.hour[k as usize].to_string());
                    ui.end_row();
                }
            });
            ui.label(RichText::new(format!("This hour: {} new today · {} heard earlier today", c.new_this_hour, c.seen_earlier_today)).small());
            let bars: Vec<u32> = p.history().iter().chain([&c.minute]).map(|m| m.iter().sum()).collect();
            let max = bars.iter().copied().max().unwrap_or(0).max(1) as f32;
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), egui::Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 0.0, theme::PANEL);
            let w = rect.width() / (HISTORY_MINUTES + 1) as f32;
            for (i, n) in bars.iter().rev().enumerate() {
                let x = rect.right() - (i + 1) as f32 * w;
                let top = rect.bottom() - rect.height() * *n as f32 / max;
                painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x + 0.5, top), egui::pos2(x + w - 0.5, rect.bottom())), 0.0, theme::ACCENT);
            }
            resp.on_hover_text(format!("Distinct devices per minute over the last hour, newest on the right (most: {max})"));
            // When each kind is usually heard, by hour of day (UTC): counts only, shaded within each row.
            let profile = p.hourly_profile();
            if profile.iter().flatten().any(|&v| v > 0) {
                ui.add_space(6.0);
                ui.label(RichText::new("When each kind is usually heard, by hour of day (UTC):").small().color(theme::TEXT_DIM))
                    .on_hover_text("Counts of each finished hour's devices summed into its hour of the day, so a device type's daily pattern shows. Counts only — no IDs — and each row is shaded against its own busiest hour. Left is 00:00, right is 23:00 UTC.");
                egui::Grid::new("presence_hours").num_columns(2).spacing([8.0, 3.0]).show(ui, |ui| {
                    for k in Kind::ALL {
                        let row: [u32; 24] = std::array::from_fn(|h| profile[h][k as usize]);
                        if row.iter().all(|&n| n == 0) {
                            continue;
                        }
                        ui.label(RichText::new(k.label()).small());
                        hour_strip(ui, &row, k.label(), "UTC");
                        ui.end_row();
                    }
                });
            }
            // When each kind is usually heard, by season: fills in only across months of running.
            let seasons = p.seasonal_profile();
            if seasons.iter().flatten().filter(|&&v| v > 0).count() > 1 {
                ui.add_space(6.0);
                ui.label(RichText::new("…and by season:").small().color(theme::TEXT_DIM))
                    .on_hover_text("Counts of each finished hour's devices summed into its season, so a device type's yearly pattern shows after the receiver has run across months. Counts only, each row shaded against its own busiest season.");
                egui::Grid::new("presence_seasons").num_columns(2).spacing([8.0, 3.0]).show(ui, |ui| {
                    for k in Kind::ALL {
                        let row: [u32; 4] = std::array::from_fn(|s| seasons[s][k as usize]);
                        if row.iter().all(|&n| n == 0) {
                            continue;
                        }
                        ui.label(RichText::new(k.label()).small());
                        season_strip(ui, &row, k.label());
                        ui.end_row();
                    }
                });
            }
        });
    }

    /// "Clock error: +x.xx ppm" and Apply, which corrects the device's `ppm` setting by it.
    pub(crate) fn calibration_line(&mut self, ui: &mut egui::Ui) {
        let cal = &self.rig.dec.cal;
        // Cells appear `ppm` high when the receiver's clock runs that much slow.
        let Some(ppm) = cal["ppm"].as_f64() else {
            ui.label(RichText::new("Clock error: measuring…").color(theme::TEXT_DIM));
            return;
        };
        let mut apply = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Clock error: {:+.2} ppm", -ppm)).strong())
                .on_hover_text(format!(
                    "±{:.2} ppm over {} measurements",
                    cal["stddev"].as_f64().unwrap_or(0.0),
                    cal["samples"].as_u64().unwrap_or(0)
                ));
            if let Some(cur) = self.rig.dev_settings["ppm"].as_i64() {
                let new = cur - ppm.round() as i64;
                if ui
                    .add_enabled(new != cur, egui::Button::new("Apply"))
                    .on_hover_text(format!(
                        "Set the radio's correction to {new} ppm (now {cur}), keep it for this dongle, and measure again"
                    ))
                    .on_disabled_hover_text("The radio is already within 0.5 ppm")
                    .clicked()
                {
                    apply = Some(new);
                }
            }
        });
        if let Some(new) = apply {
            let how = format!(
                "phone mast, ±{:.2} ppm",
                self.rig.dec.cal["stddev"].as_f64().unwrap_or(0.0)
            );
            self.keep_correction(new, how);
            self.rig.dec.cal = Value::Null;
            // Measure again, from wherever this was pressed (the Calibrate tab or Decoded).
            let show = self.rig.dec.show;
            self.start_decoder("cellscan");
            self.rig.dec.show = show;
        }
    }

    /// The running decoder's page (the same page as before it started, now with its tabs).
    pub(crate) fn decoded_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.rig.dec.running.filter(|_| self.rig.dec.show) else {
            return;
        };
        let Some(d) = def(id) else { return };
        let mut open = true;
        self.managed_window(ctx, "decoded", d.title, &mut open, [760.0, 460.0], |app, ui| app.decoder_page(ui, super::catalogue::Card::Dec(d)));
        if !open {
            self.rig.dec.show = false;
        }
    }

    /// Under the running decoder's header: the tabs that apply to it and the one in front. Table is
    /// what it received; Map, Signal and Send only where it has positions, pulses or a transmit form.
    pub(crate) fn decoder_tabs(&mut self, ui: &mut egui::Ui, d: &'static DecoderDef) {
        let id = d.id;
        let table = match id {
            "wxsat" | "sstv" => "Pictures",
            "atv" => "Video",
            "rtty" | "psk" => "Text",
            _ => "Table",
        };
        let mut items = vec![(DecTab::Table, table, "What it has received")];
        if on_its_map(id, "").is_some() {
            items.push((DecTab::Map, "Map", "Where the stations it heard are, and nothing else"));
        }
        if DEVICE_LISTS.contains(&id) || PROBED.contains(&id) {
            items.push((DecTab::Signal, "Signal", "The signal itself: pulses and bits of the device picked in the Table, or the decoder's own views of the signal"));
        }
        if sends(id) {
            items.push((DecTab::Send, "Send", "Transmit with your own rig or HackRF, through the transmit settings and checks"));
        }
        items.push((DecTab::Settings, "Settings", "Options, band scan, protocol lists and the daily log"));
        if !items.iter().any(|t| t.0 == self.rig.dec.tab) {
            self.rig.dec.tab = DecTab::Table;
        }
        theme::tabs(ui, &mut self.rig.dec.tab, &items);
        match self.rig.dec.tab {
            DecTab::Table => self.decoded_body(ui, id),
            DecTab::Map => self.decoder_map(ui, id),
            DecTab::Signal => {
                egui::ScrollArea::vertical().id_salt("decoder_signal").auto_shrink([false, false]).show(ui, |ui| {
                    if id == "digital" && !self.rig.dec.symbols.is_null() {
                        symbol_diagram(ui, &self.rig.dec.symbols);
                    }
                    if PROBED.contains(&id) {
                        self.probes_inside(ui, id, true);
                    }
                    if DEVICE_LISTS.contains(&id) {
                        self.device_signal(ui, id);
                    }
                });
            }
            DecTab::Send => {
                egui::ScrollArea::vertical().id_salt("decoder_send").auto_shrink([false, false]).show(ui, |ui| self.decoder_send(ui, id));
            }
            DecTab::Settings => {
                egui::ScrollArea::vertical().id_salt("decoder_settings").auto_shrink([false, false]).show(ui, |ui| self.decoder_settings(ui, d));
            }
        }
    }

    /// The Send tab: JS8 and FT8 answer from here; APRS and WSPR test signals go out from Transmit.
    fn decoder_send(&mut self, ui: &mut egui::Ui, id: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(id, "js8" | "ft8") {
            self.tx_compose(ui, id);
            if id == "js8" {
                ui.separator();
                self.js8_inbox_ui(ui);
                self.js8_log_ui(ui);
            }
            return;
        }
        let what = if id == "aprs" { "an APRS packet" } else { "a WSPR beacon" };
        ui.label(RichText::new(format!("Send {what} as a test signal from a HackRF, for learning, through the transmit checks.")).color(theme::TEXT_DIM));
        if ui.add(theme::primary("📶  Open Transmit", false)).clicked() {
            self.go_to("sdr_tx");
        }
    }

    /// The Map tab: only this decoder's stations with a position, on the same map tiles as the Map.
    fn decoder_map(&mut self, ui: &mut egui::Ui, id: &str) {
        let pts: Vec<(f64, f64, String)> = self
            .rig
            .dec
            .stations
            .values()
            .filter(|s| on_its_map(id, &s.symbol) == Some(true))
            .filter_map(|s| Some((s.lat?, s.lon?, s.call.clone())))
            .collect();
        ui.horizontal(|ui| {
            ui.label(match pts.len() {
                0 => "Nothing with a position yet: stations show here once one sends where it is.".to_string(),
                1 => "1 station with a position".to_string(),
                n => format!("{n} stations with a position"),
            });
            if ui.button("🗺  Open the full Map").on_hover_text("Everything heard, with its layers, satellites and your location").clicked() {
                match super::aircraft::MapKind::of_decoder(id) {
                    Some(kind) => self.show_map_on(kind),
                    None => self.go_to("aircraft"),
                }
            }
        });
        let ctx = ui.ctx().clone();
        let m = self.rig.dec.map.get_or_insert_with(|| {
            #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
            let mut options = walkers::HttpOptions::default();
            // OpenStreetMap's tile policy asks clients to cache tiles, as the main Map does.
            #[cfg(not(target_arch = "wasm32"))]
            {
                options.cache = crate::app::config_dir().map(|d| d.join("tiles"));
            }
            let mut memory = walkers::MapMemory::default();
            let _ = memory.set_zoom(8.0);
            DecMap { tiles: walkers::HttpTiles::with_options(walkers::sources::OpenStreetMap, options, ctx), memory, framed: false }
        });
        let home = self.prefs.location.or(pts.first().map(|p| (p.0, p.1))).unwrap_or((54.0, 10.0));
        if !m.framed
            && let Some(p) = pts.first()
        {
            m.memory.center_at(walkers::lat_lon(p.0, p.1));
            m.framed = true;
        }
        walkers::Map::new(Some(&mut m.tiles), &mut m.memory, walkers::lat_lon(home.0, home.1)).zoom_with_ctrl(false).show(ui, |ui, _resp, projector, _mem| {
            let painter = ui.painter();
            for (la, lo, name) in &pts {
                let at = projector.project(walkers::lat_lon(*la, *lo)).to_pos2();
                painter.circle_filled(at, 5.0, theme::ACCENT);
                painter.text(at + egui::vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(11.0), *theme::TEXT);
            }
        });
    }

    /// DAB: reception status, the ensemble's stations (click to play one) and the playing one's text.
    fn dab_body(&mut self, ui: &mut egui::Ui) {
        let d = &self.rig.dec.dab;
        let (st, ens) = (&d["status"], &d["ensemble"]);
        let status = if st["sync"] != true {
            "Searching for a DAB signal… pick the block your area uses.".to_string()
        } else {
            format!(
                "Locked · {:.0} dB · {:.0} % of the station list received{}",
                st["snr_db"].as_f64().unwrap_or(0.0),
                100.0 * st["fic_ok_ratio"].as_f64().unwrap_or(0.0),
                st["error"]
                    .as_str()
                    .map(|e| format!(" · {e}"))
                    .unwrap_or_default()
            )
        };
        ui.label(RichText::new(status).color(theme::TEXT_DIM)).on_hover_text(
            "Locked: the radio found the DAB frame timing. The percentage is how much of the station list (FIC) arrives intact; below ~90 % stations drop out.",
        );
        if let Some(label) = ens["label"].as_str() {
            ui.label(RichText::new(label).strong().size(15.0));
        }
        let playing = st["playing"].as_u64();
        let mut pick = None;
        for s in ens["services"].as_array().into_iter().flatten() {
            let sid = s["sid"].as_u64();
            let text = format!(
                "{}   {} {} kbit/s",
                s["label"].as_str().unwrap_or("?"),
                s["kind"].as_str().unwrap_or(""),
                s["bitrate"].as_u64().unwrap_or(0)
            );
            if ui
                .selectable_label(sid == playing, text)
                .on_hover_text("Play this station")
                .clicked()
            {
                pick = sid;
            }
        }
        if let Some(a) = st["audio"].as_str() {
            ui.label(RichText::new(a).small().color(theme::TEXT_DIM));
        }
        dab_ensemble_data(ui, ens);
        if d["dls"]["sid"].as_u64() == playing
            && let Some(t) = d["dls"]["text"].as_str()
        {
            ui.add(egui::Label::new(RichText::new(t).italics()).wrap());
            // DL Plus: the artist and title the station tags in the text.
            let tag = |ty: u64| {
                d["dls"]["tags"].as_array().into_iter().flatten().find(|x| x["type"].as_u64() == Some(ty)).and_then(|x| x["text"].as_str())
            };
            let song: Vec<&str> = [tag(4), tag(1)].into_iter().flatten().collect();
            if !song.is_empty() {
                ui.label(RichText::new(song.join(" – ")).strong())
                    .on_hover_text("Artist and title, as the station tags them in its text (DL Plus).");
            }
        }
        if d["epg"]["sid"].as_u64() == playing {
            for (k, what) in [("now", "Now"), ("next", "Next")] {
                let p = &d["epg"][k];
                let Some(name) = p["name"].as_str() else { continue };
                let hm = |t: i64| format!("{:02}:{:02}", t.rem_euclid(86_400) / 3600, t.rem_euclid(3600) / 60);
                let start = p["start"].as_i64().unwrap_or(0);
                let end = start + p["duration"].as_i64().unwrap_or(0);
                ui.label(format!("{what}: {name} ({}–{} UTC)", hm(start), hm(end)))
                    .on_hover_text(p["description"].as_str().filter(|s| !s.is_empty()).unwrap_or("From the station's programme guide (SPI)."));
            }
        }
        let mut block = false;
        if let Some((sid, name, tex, _)) = &self.rig.dec.dab_slide
            && Some(*sid) == playing
        {
            // Slides are 320 × 240; scale to the panel, never above twice their size.
            let s = tex.resolution_vec2();
            let k = (ui.available_width() / s.x).min(2.0);
            ui.add(egui::Image::new(tex).fit_to_exact_size(s * k).sense(egui::Sense::click()))
                .on_hover_text("Right-click to block this picture (stations send adverts as art)")
                .context_menu(|ui| {
                    if ui.button("🚫  Block this picture").on_hover_text("Never show it again; Settings › Sound lists blocked pictures").clicked() {
                        block = true;
                        ui.close();
                    }
                });
            let caption = if name.is_empty() { "Slideshow".to_string() } else { format!("Slideshow: {name}") };
            ui.label(RichText::new(caption).small().color(theme::TEXT_DIM))
                .on_hover_text("Pictures the station sends with the sound: album art, logos, news (MOT slideshow).");
        }
        if block && let Some((.., hash)) = self.rig.dec.dab_slide.take() {
            self.prefs.blocked_art.push(hash);
        }
        if let (Some(sid), Some(id)) = (pick, self.rig.dec.channel) {
            self.rig.engine.send(Command::SetChannelSettings {
                id,
                settings: json!({ "sid": sid }),
            });
        }
    }

    /// DRM: reception status, the station info and service list (click to play one), the detected
    /// mode, a live constellation and the MER/SNR readout.
    fn drm_body(&mut self, ui: &mut egui::Ui) {
        let d = self.rig.dec.drm.clone();
        let (st, station) = (&d["status"], &d["station"]);
        let fac = st["fac_lock"] == true;
        let status = if !fac {
            "Searching for a DRM signal… on real hardware, HF needs the radio's direct-sampling mode or an upconverter.".to_string()
        } else {
            format!(
                "Locked · mode {} · {} kHz · {:.0} dB SNR · {:.0} dB MER{}",
                st["mode"].as_str().unwrap_or("?"),
                st["so_khz"].as_f64().map(|v| format!("{v:.0}")).unwrap_or_else(|| "?".into()),
                st["snr_db"].as_f64().unwrap_or(0.0),
                st["mer_db"].as_f64().unwrap_or(0.0),
                st["error"].as_str().map(|e| format!(" · {e}")).unwrap_or_default(),
            )
        };
        ui.label(RichText::new(status).color(theme::TEXT_DIM)).on_hover_text(
            "Locked: the receiver found the OFDM frame timing and decoded the FAC. MER/SNR show the signal quality; below ~15 dB audio breaks up.",
        );
        let label = station["label"].as_str().unwrap_or("").trim();
        if !label.is_empty() {
            ui.label(RichText::new(label).strong().size(15.0));
        }
        let mut meta = Vec::new();
        for k in ["country", "language"] {
            if let Some(v) = station[k].as_str().filter(|v| !v.is_empty()) {
                meta.push(v.to_string());
            }
        }
        if !meta.is_empty() {
            ui.label(RichText::new(meta.join(" · ")).small().color(theme::TEXT_DIM));
        }
        let mut pick = None;
        for s in station["services"].as_array().into_iter().flatten() {
            let text = format!(
                "{}   {}",
                s["label"].as_str().unwrap_or("?"),
                s["codec"].as_str().unwrap_or(""),
            );
            if ui.selectable_label(false, text).on_hover_text("Play this service").clicked() {
                pick = s["id"].as_u64();
            }
        }
        if let Some(a) = st["audio"].as_str().filter(|a| !a.is_empty()) {
            ui.label(RichText::new(a).small().color(theme::TEXT_DIM));
        }
        if let Some(t) = station["text"].as_str().filter(|t| !t.is_empty()) {
            ui.add(egui::Label::new(RichText::new(t).italics()).wrap())
                .on_hover_text("The text message the station sends with the sound.");
        }
        constellation(ui, &st["constellation"]);
        if let (Some(id), Some(sid)) = (self.rig.dec.channel, pick) {
            self.rig.engine.send(Command::SetChannelSettings {
                id,
                settings: json!({ "service": sid }),
            });
        }
    }

    fn decoded_body(&mut self, ui: &mut egui::Ui, id: &str) {
        if id == "remote_id" || id == "droneid" {
            self.drones_body(ui);
            return;
        }
        if id == "dect" {
            self.dect_body(ui);
            return;
        }
        if id == "sonde" {
            egui::ScrollArea::vertical().id_salt("decoded_sonde").show(ui, |ui| self.sonde_body(ui));
            return;
        }
        if id == "gsm" {
            egui::ScrollArea::vertical().id_salt("decoded_gsm").show(ui, |ui| self.gsm_body(ui));
            return;
        }
        if id == "gnss" {
            egui::ScrollArea::vertical().id_salt("decoded_gnss").show(ui, |ui| self.gps_body(ui));
            return;
        }
        if id == "tetra" {
            egui::ScrollArea::vertical().id_salt("decoded_tetra").show(ui, |ui| self.tetra_body(ui));
            return;
        }
        if id == "stdc" {
            egui::ScrollArea::vertical().id_salt("decoded_stdc").show(ui, |ui| self.stdc_body(ui));
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if id == "js8" {
            self.js8_activity_ui(ui);
        }
        let now = self.now;
        let ago = |t: f64| clock(now, t);
        let no_mesh_keys = self.mesh_keys("meshtastic").is_empty() && self.mesh_keys("meshcore").is_empty();
        let (home, dial) = (self.prefs.location, self.decoder_dial());
        let st = &mut self.rig.dec;
        ui.horizontal(|ui| {
            if let Some(vfo) = st
                .vfo
                .and_then(|v| self.rig.channels.iter().find(|c| c.id == v))
            {
                ui.label(
                    // MHz like the band list and the readout, also below 1 MHz (NAVTEX 0.518).
                    RichText::new(format!("{:.4} MHz", (self.rig.center_hz + vfo.offset_hz) / 1e6))
                        .monospace()
                        .strong(),
                );
            }
            if ui
                .button("Clear")
                .on_hover_text("Forget everything decoded so far")
                .clicked()
            {
                st.log.clear();
                st.devices.clear();
                st.raw.clear();
                st.stations.clear();
                st.wx.clear();
                st.wx_times.clear();
                st.wx_first.clear();
                st.wx_flip = None;
                st.wx_show = None;
                st.wx_tex = Default::default();
                st.text.clear();
                st.psk.clear();
                st.pics.clear();
            }
            if id == "wxsat"
                && st.wx_scan().is_some()
                && ui
                    .button("Show on the map")
                    .on_hover_text("Lay the picture over the ground it shows, on the Map's satellite view: pick the satellite that sent it there")
                    .clicked()
            {
                (self.show_aircraft, self.map_sats) = (true, true);
            }
            // The others have their own Map tab, which opens the full Map too.
            if id == "uat"
                && ui
                    .button("Show on the map")
                    .on_hover_text("Open the map with every station that sent its position")
                    .clicked()
            {
                // show_map_on(Aircraft), with `st` borrowed: in front even when the Map was open behind.
                self.show_aircraft = true;
                self.mapdata.want = Some(crate::ui::aircraft::MapKind::Aircraft);
                self.tabs.active = Some("aircraft");
            }
        });
        ui.separator();
        if id == "dvbt" {
            self.dvbt_body(ui);
            return;
        }
        if id == "datv" {
            self.datv_body(ui);
            return;
        }
        if id == "vor" {
            let (t, p) = &st.vor;
            ui.label(RichText::new(vor_line(p)).heading());
            let note = if p.is_null() {
                "Listening… a reading comes once a second while a VOR or ILS is heard. The ident is keyed every 10–30 s."
            } else if self.now - t > 3.0 {
                "Signal lost: this is the last reading."
            } else if p["type"] == "vor" {
                "Radial: your direction from the station, against magnetic north. Quality: how steady the last 5 s were (100 % = steady)."
            } else {
                "DDM: difference in depth of modulation, 90 Hz tone minus 150 Hz tone. Full needle deflection is about 0.155 (localizer) or 0.175 (glideslope)."
            };
            ui.label(RichText::new(note).color(theme::TEXT_DIM));
            return;
        }
        if id == "wxsat" {
            let a = &st.wx_status;
            let stage = a["stage"].as_str().unwrap_or("searching");
            let mut line = format!(
                "{} · {stage}",
                a["mode"].as_str().unwrap_or("").to_uppercase()
            );
            if let Some(n) = a["frames_ok"].as_u64() {
                line += &format!(" · {n} frames");
            }
            if let Some(n) = a["lines"].as_u64().filter(|n| *n > 0 || a["mode"] != "hrit") {
                line += &format!(" · {n} lines");
            }
            if let Some(n) = a["files"].as_u64().filter(|n| *n > 0) {
                line += &format!(" · {n} files, the last {}", a["last_file"].as_str().unwrap_or("?"));
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new(line).color(theme::TEXT_DIM)).on_hover_text(
                    "Searching: no satellite signal yet (is one overhead?). Viterbi/frames locked: the data is coming in. Packets/lines: the picture is being built.",
                );
                let chans: Vec<String> = st.wx.keys().cloned().collect();
                for c in chans {
                    let name = match c.as_str() {
                        "64" => "Visible 1",
                        "65" => "Visible 2",
                        "66" => "Near infrared",
                        "67" => "Infrared 1",
                        "68" => "Infrared 2",
                        "69" => "Infrared 3",
                        "1" => "AVHRR 1 (visible)",
                        "2" => "AVHRR 2 (near infrared)",
                        "3" => "AVHRR 3 (infrared)",
                        "4" => "AVHRR 4 (thermal)",
                        "5" => "AVHRR 5 (thermal)",
                        "AB" => "APT (both halves)",
                        other => other,
                    };
                    if ui.selectable_label(st.wx_show.as_deref() == Some(c.as_str()), name)
                        .on_hover_text("Show this channel of the camera; infrared also works at night")
                        .clicked()
                    {
                        st.wx_show = Some(c);
                        st.wx_dirty = true;
                    }
                }
                for (name, chans) in WX_RGB {
                    if chans.iter().all(|c| st.wx.contains_key(*c))
                        && ui.selectable_label(st.wx_show.as_deref() == Some(name), format!("RGB {name}"))
                            .on_hover_text(format!("False colour: channels {} as red, green and blue, lined up line by line", name.chars().map(String::from).collect::<Vec<_>>().join(", ")))
                            .clicked()
                    {
                        st.wx_show = Some(name.into());
                        st.wx_dirty = true;
                    }
                }
            });
            #[cfg(not(target_arch = "wasm32"))]
            if matches!(a["mode"].as_str(), Some("lrpt" | "lrpt80")) {
                let mut on = st.wx_soft.is_some();
                let tip = "Writes the demodulator's soft symbols to a .s file in the recordings folder (signed bytes, I and Q in turn), for SatDump or another decoder to read later";
                let toggled = ui.horizontal(|ui| {
                    let r = ui.checkbox(&mut on, "Save soft symbols").on_hover_text(tip).changed();
                    if let Some((path, n)) = &st.wx_soft {
                        ui.label(RichText::new(format!("{} · {:.1} MB", path.display(), *n as f64 / 1e6)).small().color(theme::TEXT_DIM));
                    }
                    r
                }).inner;
                if toggled {
                    self.toggle_wx_soft();
                }
            }
            self.wx_auto_flip();
            let st = &mut self.rig.dec;
            let a = &st.wx_status;
            if a["mode"] == "hrit" {
                let saved = pictures_view(
                    ui,
                    st,
                    "GOES pictures appear here as each image file completes; other files (text, charts) are counted above.",
                );
                self.saved_toast(saved);
                return;
            }
            st.refresh_wx(ui.ctx());
            let size = st.wx_tex.size();
            if size.x > 0.0 {
                let mut saved = None;
                ui.horizontal(|ui| {
                    let mut flip = st.wx_flip == Some(true);
                    if ui.checkbox(&mut flip, "Turn 180°").on_hover_text("A pass going north comes upside down: turned, north is up. Set by itself from the satellite's orbit when it is downloaded (Map, satellite view)").changed() {
                        st.wx_flip = Some(flip);
                    }
                    if ui.button("Save PNG").on_hover_text("Save the picture shown in Pictures/RustSDR in your home folder").clicked()
                        && let Some((w, rgb)) = st.wx_rgb()
                    {
                        saved = Some(save_png(&format!("wxsat {}", st.wx_show.as_deref().unwrap_or("")), &rgb, w));
                    }
                });
                let w = ui.available_width();
                let turned = st.wx_flip == Some(true);
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| st.wx_tex.show_turned(ui, egui::vec2(w, w * size.y / size.x), egui::Sense::hover(), turned));
                self.saved_toast(saved);
            } else {
                waiting(ui, "The picture appears here line by line while a satellite passes.");
            }
            return;
        }
        if id == "sstv" {
            let saved = pictures_view(
                ui,
                st,
                "Listening… a picture appears line by line once one starts: SSTV with its opening code, a fax chart with its start tone. 20 m SSTV is busiest at weekends.",
            );
            self.saved_toast(saved);
            return;
        }
        if id == "atv" {
            let a = &st.atv;
            let status = match (a["standard"].as_str(), a["h_locked"].as_bool() == Some(true) && a["v_locked"].as_bool() == Some(true)) {
                (Some(std), true) => format!(
                    "Locked · {std} · {}{}",
                    if a["colour"].as_bool() == Some(true) { "colour" } else { "black and white" },
                    a["snr_db"].as_f64().map(|s| format!(" · {s:.0} dB")).unwrap_or_default()
                ),
                _ => "Searching for a video signal… tune exactly onto it; FM drone video looks like a wide, flat block about 10–20 MHz wide.".into(),
            };
            #[allow(unused_mut)]
            let mut saved: Option<Result<String, String>> = None;
            ui.horizontal(|ui| {
                ui.label(RichText::new(status).color(theme::TEXT_DIM)).on_hover_text(
                    "Locked means the picture's line and frame timing were found. 625/50 is PAL (Europe), 525/60 is NTSC (Americas, Japan). Colour needs at least about 10 MS/s. Sound on a 6.5 MHz subcarrier plays when the radio runs at 14 MS/s or more.",
                );
                let (t, fps) = st.video_fps;
                if now - t < 2.0 {
                    ui.label(RichText::new(format!("{fps:.0} frames/s")).color(theme::TEXT_DIM))
                        .on_hover_text("Pictures shown per second (at most 10)");
                }
                if !st.video_last.is_null()
                    && ui.button("Snapshot").on_hover_text("Save the current picture as PNG in Pictures/RustSDR in your home folder").clicked()
                    && let Some(img) = video_image(&st.video_last)
                {
                    let rgb: Vec<u8> = img.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
                    saved = Some(save_png("video", &rgb, st.video_last["width"].as_u64().unwrap_or(0) as usize));
                }
            });
            if let Some(t) = &st.video {
                let size = t.resolution_vec2();
                let avail = ui.available_size();
                // Show at 4:3, as large as fits.
                let w = avail.x.min(avail.y * 4.0 / 3.0).max(80.0);
                ui.centered_and_justified(|ui| {
                    ui.add(
                        egui::Image::new((t.id(), size))
                            .fit_to_exact_size(egui::vec2(w, w * 3.0 / 4.0)),
                    );
                });
            }
            match saved {
                Some(Ok(at)) => self.toast(format!("Saved {at}"), false),
                Some(Err(e)) => self.toast(format!("Could not save the picture: {e}"), true),
                None => {}
            }
            return;
        }
        if id == "dab" {
            self.dab_body(ui);
            return;
        }
        if id == "drm" {
            self.drm_body(ui);
            return;
        }
        if id == "freedv" {
            self.freedv_body(ui);
            return;
        }
        if id == "rtty" {
            let status = if st.status.is_empty() {
                "Searching for a tone pair…"
            } else {
                st.status.as_str()
            };
            ui.label(RichText::new(status).color(theme::TEXT_DIM))
                .on_hover_text("Found automatically: speed in baud, the distance between the two tones, and whether mark is the lower tone (inverted).");
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&st.text).monospace()).wrap());
                });
            return;
        }
        if id == "psk" {
            if st.psk.is_empty() {
                waiting(ui, "Searching for PSK signals…");
            }
            let mut rows: Vec<_> = st.psk.values().collect();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (hz, mode, text) in rows {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{hz:>6.0} Hz {mode:<8}")).monospace().color(theme::TEXT_DIM))
                            .on_hover_text("Audio frequency of the signal (USB) and its speed, found automatically");
                        // The newest text, on one line.
                        let flat = text.replace(['\r', '\n'], " ");
                        let tail = &flat[flat.floor_char_boundary(flat.len().saturating_sub(160))..];
                        ui.add(egui::Label::new(RichText::new(tail).monospace()).truncate());
                    });
                }
            });
            return;
        }
        if id == "skimmer" && !st.ncdxf.is_empty() {
            ncdxf_chart(ui, &st.ncdxf);
        }
        // A JS8/FT8 line clicked: reply to that station.
        let mut picked: Option<Value> = None;
        let lookup = self.prefs.call_lookup.clone();
        let mut open_keys = false;
        let mut open_calibrate = false;
        let mut key_change = None;
        let mut own_toggle: Option<String> = None;
        let mut follower_set: Option<bool> = None;
        let mut sat_doppler = false;
        // Edited against local copies (the message list below holds `st`); written back after the list.
        let mut alert_on = self.prefs.acars_alerts.on;
        let mut alert_words = self.prefs.acars_alerts.words.clone();
        let pickable = matches!(id, "js8" | "ft8") && !cfg!(target_arch = "wasm32");
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match id {
            "wspr" => {
                if st.log.is_empty() {
                    waiting(ui, "Listening… spots appear at the end of each 2-minute slot (even UTC minutes). To see distances, set your location on the Map tab (Set your location, or type it).");
                }
                egui::Grid::new("wspr").striped(true).num_columns(8).spacing([12.0, 4.0]).show(ui, |ui| {
                    for (h, tip) in [
                        ("UTC", "Start of the 2-minute slot"),
                        ("Call", "The beacon's callsign"),
                        ("Grid", "Its Maidenhead grid square"),
                        ("dBm", "Transmit power it reports: 30 dBm = 1 W, 37 dBm = 5 W, 23 dBm = 0.2 W"),
                        ("SNR", "Signal-to-noise ratio in 2500 Hz; WSPR decodes down to about −29 dB"),
                        ("MHz", "Frequency of the signal"),
                        ("Drift", "Frequency drift, Hz per minute"),
                        ("km", "Distance from your location to the centre of its grid square"),
                    ] {
                        ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
                    }
                    ui.end_row();
                    for (_, _, p) in &st.log {
                        let t = p["time"].as_f64().unwrap_or(0.0).rem_euclid(86_400.0) as u64;
                        ui.label(RichText::new(format!("{:02}:{:02}", t / 3600, t / 60 % 60)).monospace());
                        ui.label(RichText::new(p["call"].as_str().unwrap_or("")).monospace().strong());
                        ui.label(RichText::new(p["grid"].as_str().unwrap_or("")).monospace());
                        ui.label(p["dbm"].as_i64().unwrap_or(0).to_string());
                        ui.label(format!("{:+.0}", p["snr"].as_f64().unwrap_or(0.0)));
                        let audio = p["freq_hz"].as_f64().unwrap_or(0.0);
                        ui.label(RichText::new(dial.map_or(format!("+{audio:.0} Hz"), |d| format!("{:.6}", (d + audio) / 1e6))).monospace());
                        ui.label(format!("{:+.1}", p["drift"].as_f64().unwrap_or(0.0)));
                        let pos = p["lat"].as_f64().zip(p["lon"].as_f64());
                        let km = home.zip(pos).map(|(a, b)| distance_km(a, b));
                        ui.horizontal(|ui| {
                            ui.label(km.map_or("–".into(), |k| format!("{k:.0}")));
                            map_button(ui, pos, &mut st.map_goto);
                        });
                        ui.end_row();
                    }
                });
            }
            "navtex" => {
                if st.log.is_empty() {
                    waiting(ui, "Listening… each coast station sends in its own 10-minute slot every 4 hours; messages appear when they are complete.");
                }
                let mut groups = BTreeMap::<(String, String), Vec<_>>::new();
                // Only NAVTEX messages (they carry a station letter); other decoders' lines never show here.
                for e in st.log.iter().filter(|e| e.2["station"].is_string()) {
                    let k = |f: &str| e.2[f].as_str().unwrap_or("?").to_string();
                    groups.entry((k("station"), k("type"))).or_default().push(e);
                }
                for ((station, kind), msgs) in groups {
                    let name = msgs[0].2["type_name"].as_str().unwrap_or("");
                    // Selective calls (SITOR-B SELFEC) have no station: one group of them all.
                    let title = if station.is_empty() { format!("{name}s ({})", msgs.len()) } else { format!("Station {station} · {kind} {name} ({})", msgs.len()) };
                    egui::CollapsingHeader::new(title)
                        .id_salt(("navtex", &station, &kind))
                        .default_open(true)
                        .show(ui, |ui| {
                            for (t, _, m) in msgs {
                                let mut head = match m["selcall"].as_str() {
                                    Some(to) => format!("To {to}"),
                                    None => format!("No. {}", m["number"].as_u64().map_or("??".into(), |n| format!("{n:02}"))),
                                };
                                if m["complete"] == false {
                                    head += " · incomplete";
                                }
                                ui.label(RichText::new(format!("{head} · {}", ago(*t))).small().color(theme::TEXT_DIM));
                                ui.add(egui::Label::new(RichText::new(m["text"].as_str().unwrap_or("")).monospace()).wrap());
                                ui.add_space(4.0);
                            }
                        });
                }
            }
            "ism" | "zwave" | "wmbus" | "ble_adv" | "zigbee" | "nrf24" | "ant" | "badger_orion" | "homeauto" | "wisun" | "zigbee_subghz" | "zwave_lr" | "sigfox" | "wifi_beacon" => {
                if !st.devices.values().any(|d| d.kind == id) {
                    let hint = match id {
                        "zwave" => "Listening… Z-Wave devices send when used or when they report (sensors every few minutes; switch a light to test).",
                        "wmbus" => "Listening… most meters send every 10 s to 15 min, but some heat-cost allocators (Metrona, Brunata) send only a few times a day and a few need a button press, so give those time.",
                        "wisun" => "Listening… a Wi-SUN network hops over many channels, so one channel hears each device now and then.",
                        "zigbee_subghz" => "Listening… devices send when used or when they report; 868.3 MHz in Europe, 906–924 MHz in North America.",
                        "zwave_lr" => "Listening… Z-Wave LR devices send when used or when they report; a network uses 912 MHz or 920 MHz, so try the other band too.",
                        "wifi_beacon" => "Listening… needs a radio running at 11 MS/s or more on 2.4 GHz (a HackRF at 20 MS/s). Access points send a beacon every 0.1 s; networks with 802.11b rates turned off send theirs in OFDM, which is not decoded.",
                        "sigfox" => "Listening… Sigfox devices send a few times an hour to a few times a day (at most 140 messages a day), so give it time; each message takes 1–2 s and comes up to three times.",
                        "ble_adv" | "zigbee" | "ant" => "Listening… needs a radio running at 4 MS/s or more on 2.4 GHz (HackRF).",
                        "nrf24" => "Listening… nRF24 links send when used or when a sensor reports. Try the other channels and rates in the card; each device found shows its channel.",
                        "badger_orion" => "Listening… a meter is on this channel for 150 s at a time, then hops to another.",
                        "homeauto" => "Listening… thermostats report every few minutes; turn a radiator knob or open a window to test. PCA 301 plugs are on 868.95 MHz, tado° on 868.32 MHz.",
                        _ => "Listening… devices appear when they transmit (most sensors every 30–60 s; press a remote to test).",
                    };
                    waiting(ui, hint);
                }
                egui::Grid::new("devices").striped(true).num_columns(6).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("");
                    for (h, tip) in [
                        ("Device", "The protocol (the kind of chip or brand) it uses"),
                        ("ID", "The device's own code; it changes on some sensors when the battery is replaced"),
                        ("Readings", "The last values it sent"),
                        ("Heard", "How many times"),
                        ("Last", "Date and time of the last transmission"),
                    ] {
                        ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
                    }
                    ui.end_row();
                    // Only what this decoder heard (the list keeps the others for when they run again).
                    let mut devs: Vec<&Device> = st.devices.values().filter(|d| d.kind == id).collect();
                    devs.sort_by(|a, b| b.seen.total_cmp(&a.seen));
                    let h = ui.spacing().interact_size.y;
                    let keys = &mut self.keys;
                    let saved = &self.ai_keys;
                    let own_now = &self.prefs.own_devices;
                    for d in devs {
                        if theme::off_screen(ui, h) {
                            ui.end_row();
                            continue;
                        }
                        ui.horizontal(|ui| {
                            theme::copy_json(ui, &d.last);
                            // A "mine" star on fixed-ID devices: mark your own, then its heard-by-hour
                            // pattern builds up in the panel below. Hashed-ID kinds get no star.
                            if OWN_KINDS.contains(&id) {
                                let okey = format!("{} {} {}", d.kind, d.protocol, d.id);
                                let mine = own_now.contains_key(&okey);
                                let r = ui.selectable_label(mine, if mine { "★" } else { "☆" }).on_hover_text(if mine {
                                    "Your own device — RustSDR logs when its ID is heard, by hour of day (panel below). Click to unmark."
                                } else {
                                    "Mark as your own, to see what its fixed ID gives away: how often, and at which hours, a receiver nearby could log it."
                                });
                                if theme::named(r, &format!("Mine {okey}")).clicked() {
                                    own_toggle = Some(okey);
                                }
                            }
                        });
                        // ISM devices carry their burst, packet decoders their frame: open it like an undecoded pattern.
                        if d.last["pulses_us"].is_array() || d.last["frame_hex"].is_string() {
                            let key = format!("dev {} {}", d.protocol, d.id);
                            let open = st.patterns.selected.as_deref() == Some(key.as_str());
                            if ui.selectable_label(open, format!("{} {}", if open { "⏷" } else { "⏵" }, d.protocol)).on_hover_text("Show its pulses or bits in the Signal tab, and ask the AI to explain them").clicked() {
                                st.patterns.selected = Some(key);
                                st.tab = DecTab::Signal;
                            }
                        } else if let Some(maker) = d.protocol.strip_prefix("tpms_") {
                            ui.label(format!("Tyre sensor ({maker})")).on_hover_text("Car tyre-pressure sensor. Its ID is shown only as a code that is new every session");
                        } else {
                            ui.label(&d.protocol);
                        }
                        let tyre = d.protocol.starts_with("tpms_") && !d.id.is_empty();
                        ui.label(RichText::new(if tyre { format!("#{}", d.id) } else { d.id.clone() }).monospace());
                        // Encrypted, or keyed already: a Key button opens the key editor under the row.
                        let row = format!("{} {}", d.protocol, d.id);
                        let rk = super::keys::row_key(&d.kind, &d.protocol, &d.last, d.sid.as_deref());
                        let has_key = rk.as_ref().is_ok_and(|k| k.slots.iter().any(|(n, _)| saved.contains_key(n)));
                        ui.horizontal(|ui| {
                            if super::keys::row_encrypted(&d.last) || has_key {
                                let open = keys.row.as_deref() == Some(row.as_str());
                                let r = ui.selectable_label(open, "Key").on_hover_text("Enter the key for this device, or see the one saved");
                                if theme::named(r, &format!("Key for {row}")).clicked() {
                                    keys.row = (!open).then(|| row.clone());
                                }
                                if has_key {
                                    let status = if d.last["decrypted"] == true {
                                        "Key saved · decrypted"
                                    } else if d.last.get("key_error").is_some() {
                                        "Key saved · wrong key"
                                    } else {
                                        "Key saved"
                                    };
                                    ui.label(RichText::new(status).small().color(if status.ends_with("wrong key") { theme::WARN } else { theme::GOOD }));
                                }
                            }
                            ui.label(readings(&d.last)).on_hover_ui(|ui| _ = ui.label(serde_json::to_string_pretty(&d.last).unwrap_or_default()));
                        });
                        ui.label(d.count.to_string());
                        ui.label(RichText::new(ago(d.seen)).color(theme::TEXT_DIM));
                        ui.end_row();
                        if keys.row.as_deref() == Some(row.as_str()) {
                            for _ in 0..3 {
                                ui.label("");
                            }
                            ui.vertical(|ui| key_change = key_change.take().or(super::keys::row_key_ui(ui, keys, saved, &rk, &row)));
                            ui.end_row();
                        }
                    }
                });
                st.netmap.ui(ui, id);
                // What your own devices give away: the hour-of-day pattern of each starred device.
                let mine: Vec<&OwnDevice> = self
                    .prefs
                    .own_devices
                    .iter()
                    .filter(|(k, _)| k.starts_with(&format!("{id} ")))
                    .map(|(_, o)| o)
                    .collect();
                if !mine.is_empty() {
                    ui.add_space(8.0);
                    egui::CollapsingHeader::new("What your own devices give away").show(ui, |ui| {
                        ui.label(RichText::new("For the devices you starred: how often each fixed ID was heard, by hour of day (your local time). Kept on this computer only — a receiver nearby could log the same about you.").small().color(theme::TEXT_DIM));
                        egui::Grid::new("own_devices").num_columns(3).spacing([10.0, 3.0]).show(ui, |ui| {
                            for o in &mine {
                                let total: u32 = o.hours.iter().sum();
                                ui.label(RichText::new(&o.label).monospace().small());
                                ui.label(RichText::new(format!("{total}×")).small()).on_hover_text("Times heard since you marked it");
                                hour_strip(ui, &o.hours, &o.label, "local");
                                ui.end_row();
                            }
                        });
                    });
                }
                // Tyre sensors heard together grouped into vehicles (this session only).
                let cars = st.vehicles.groups();
                if !cars.is_empty() {
                    ui.add_space(8.0);
                    egui::CollapsingHeader::new(format!("Vehicles seen ({})", cars.len())).show(ui, |ui| {
                        ui.label(RichText::new("Tyre-pressure sensors heard together again and again are one vehicle. The IDs are this session's codes only; a vehicle cannot be followed to another session.").small().color(theme::TEXT_DIM));
                        for (n, car) in cars.iter().enumerate() {
                            let ids = car.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(" ");
                            ui.label(RichText::new(format!("Vehicle {} — {} sensors: {ids}", n + 1, car.len())).monospace().small());
                        }
                    });
                }
                // Remote controls pressed around the same times grouped into households.
                let homes = st.remotes.households();
                if !homes.is_empty() {
                    ui.add_space(8.0);
                    egui::CollapsingHeader::new(format!("Households seen ({})", homes.len())).show(ui, |ui| {
                        ui.label(RichText::new("Remote controls (keys, doorbells, switches) whose presses fall around the same times again and again are grouped as one household. The IDs are this session's codes only.").small().color(theme::TEXT_DIM));
                        for (n, home) in homes.iter().enumerate() {
                            let ids = home.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(" ");
                            ui.label(RichText::new(format!("Household {} — {} remotes: {ids}", n + 1, home.len())).monospace().small());
                        }
                    });
                }
                // Remotes with a similar daily rhythm (clustered on their hour-of-day pattern).
                let rhythms = st.remotes.by_schedule();
                if !rhythms.is_empty() {
                    ui.add_space(8.0);
                    egui::CollapsingHeader::new(format!("Similar daily rhythm ({})", rhythms.len())).show(ui, |ui| {
                        ui.label(RichText::new("Remotes used at similar times of day, clustered on their hour-of-day pattern. Coarser than households and not a certain group — two separate homes that keep the same hours look alike. IDs are this session's codes only.").small().color(theme::TEXT_DIM));
                        for (n, grp) in rhythms.iter().enumerate() {
                            let ids = grp.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(" ");
                            ui.label(RichText::new(format!("Rhythm {} — {} remotes: {ids}", n + 1, grp.len())).monospace().small());
                        }
                    });
                }
                // Follower warning: tyre sensors heard at several of your places over time.
                ui.add_space(8.0);
                let mut watch = self.prefs.tpms_follower;
                if ui
                    .checkbox(&mut watch, "Watch for followers")
                    .on_hover_text("Keep a record of which tyre sensors are heard at your places, and warn if the same vehicle turns up at several of them. Codes are then kept stable (hashed with a salt on this computer) so a car can be matched across sessions; off keeps a code that is new every run. Needs your location set in Position.")
                    .changed()
                {
                    follower_set = Some(watch);
                }
                if self.prefs.tpms_follower {
                    let cands = self.prefs.followers.candidates();
                    if cands.is_empty() {
                        ui.label(RichText::new(format!("No follower seen. {} tyre sensors tracked; sightings kept {} days.", self.prefs.followers.len(), self.prefs.tpms_follower_days)).small().color(theme::TEXT_DIM));
                    } else {
                        // Group the warning by vehicle: a car's sensors heard together are one follower.
                        let followers = sdr_session::followers::by_vehicle(&cands, &st.vehicles.groups());
                        ui.label(RichText::new(format!("⚠ {} vehicle(s) heard at several of your places:", followers.len())).color(theme::WARN));
                        for f in &followers {
                            let who = if f.sensors.len() > 1 {
                                format!("Vehicle: {}", f.sensors.iter().map(|s| format!("#{s}")).collect::<Vec<_>>().join(" "))
                            } else {
                                format!("Sensor #{}", f.sensors[0])
                            };
                            ui.label(RichText::new(format!("{who} — {} places", f.places.len())).monospace().small()).on_hover_text(f.places.join("   "));
                        }
                    }
                    if self.prefs.location.is_none() {
                        ui.label(RichText::new("Set your location in Position so places can be told apart.").small().color(theme::WARN));
                    }
                }
                if !st.raw.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} transmissions no decoder understood.", st.raw.len())).color(theme::TEXT_DIM));
                        if ui.button("Look at them").on_hover_text("Their pulses and bits, in the Signal tab").clicked() {
                            st.tab = DecTab::Signal;
                        }
                    });
                }
            }
            "digital" => {
                if st.log.is_empty() {
                    waiting(ui, "Listening… calls appear when someone keys up. Repeaters send both time slots; IDs are radio IDs (DMR, NXDN, P25) or callsigns (YSF, D-Star, M17). P25, MPT 1327 and EDACS control channels list grants and site information.");
                }
                egui::Grid::new("calls").striped(true).num_columns(8).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("");
                    for (h, tip) in [
                        ("Time", "When the call started"),
                        ("Protocol", "DMR (with colour code), dPMR (channel code), NXDN (RAN), P25 (NAC), YSF, D-Star, M17, MPT1327 or EDACS"),
                        ("Slot", "DMR time slot 1 or 2"),
                        ("From › To", "Radio ID › talkgroup (TG) or radio ID (private call), or callsign › callsign. Click an ID to name it, give it a priority or lock it out."),
                        ("Alias", "Talker alias: the name or callsign the radio sends"),
                        ("GPS", "Position sent during the call"),
                        ("", "Duration, text message or what else was sent"),
                    ] {
                        ui.label(RichText::new(h).small().strong().color(theme::TEXT_DIM)).on_hover_text(tip);
                    }
                    ui.end_row();
                    let (dir, names) = (&super::talkgroups::Index::new(&self.prefs.talkgroups), &self.radioid);
                    for (t, _, p) in &st.log {
                        theme::copy_json(ui, p);
                        let n = |k: &str| p[k].as_u64();
                        // Locked-out calls stay listed (to unlock them), greyed.
                        let locked = super::talkgroups::locked(dir, p);
                        ui.visuals_mut().override_text_color = locked.then_some(*theme::TEXT_FAINT);
                        ui.label(RichText::new(ago(*t)).small().color(theme::TEXT_DIM));
                        let code = n("color_code").map(|c| format!(" · CC {c}")).or(n("ran").map(|r| format!(" · RAN {r}"))).or(n("nac").map(|c| format!(" · NAC {c:03X}")));
                        ui.label(format!("{}{}", p["protocol"].as_str().unwrap_or("?"), code.unwrap_or_default()));
                        ui.label(n("slot").map(|s| s.to_string()).unwrap_or_default());
                        if let Some(e) = super::talkgroups::who(ui, p, dir, names) {
                            self.talk.show_edit(e);
                        }
                        ui.label(p["alias"].as_str().unwrap_or(""));
                        ui.horizontal(|ui| {
                            let pos = p["gps"]["lat"].as_f64().zip(p["gps"]["lon"].as_f64());
                            ui.label(pos.map_or(String::new(), |(la, lo)| format!("{la:.4}, {lo:.4}")));
                            map_button(ui, pos, &mut st.map_goto);
                        });
                        ui.horizontal(|ui| {
                            if p["encrypted"] == true {
                                ui.label(RichText::new("ENCRYPTED").small().strong().color(theme::BAD));
                            }
                            if locked {
                                ui.label(RichText::new("LOCKED OUT").small().strong());
                            }
                            let mut what = match p["kind"].as_str() {
                                Some("voice_start" | "voice") => "talking…".to_string(),
                                Some("voice_end") => format!("{:.1} s", p["duration_s"].as_f64().unwrap_or(0.0)),
                                _ => p["text"].as_str().or(p["info"].as_str()).unwrap_or("").to_string(),
                            };
                            if matches!(p["kind"].as_str(), Some("voice_start" | "voice" | "voice_end")) {
                                for k in ["text", "info"] {
                                    if let Some(t) = p[k].as_str() {
                                        what = format!("{what} · {t}");
                                    }
                                }
                            }
                            ui.label(what);
                            if let Some(b) = p["ber"].as_f64() {
                                let c = if b < 2.0 { theme::GOOD } else if b < 5.0 { theme::WARN } else { theme::BAD };
                                ui.label(RichText::new(format!("BER {b:.1} %")).small().color(c))
                                    .on_hover_text("Bit error rate: bits the voice error correction had to fix, in % of those it checks. Below 2 % sounds clean, above 5 % breaks up.");
                            }
                        });
                        ui.end_row();
                    }
                });
            }
            _ => {
                if st.log.is_empty() {
                    let hint = if id == "js8" {
                        "Listening… JS8 decodes at the end of each 15 s period. Most activity is in the evening on 40 m. Columns: signal-to-noise, time offset (DT), audio frequency, message."
                    } else if id == "ft8" {
                        "Listening… decodes appear at the end of each period. Columns: signal-to-noise, time offset, audio frequency, message."
                    } else if id == "ais" {
                        "Listening… ships send their position every 2–10 s while moving, every 3 min at anchor; names every 6 min."
                    } else if id == "pager" {
                        "Listening… pager networks send in bursts. Columns: protocol, pager address (capcode), type, message."
                    } else if id == "cubesat" {
                        "Listening… a satellite is heard only while it passes over, a few times a day for about 10 minutes. Keep it tuned through its Doppler shift."
                    } else if id == "falcon9" {
                        "Listening… the second stage sends only around a launch; aim the antenna at it. GPS lines appear as text, and the video goes to a .ts file."
                    } else if id == "acars" {
                        "Listening… airliners send messages every few minutes, more around airports; an aero satellite channel sends every few seconds. Columns: system, registration, flight, label (message type), text."
                    } else if id == "hfdl" {
                        "Listening… each ground station sends a squitter every 32 s on its frequencies in use; aircraft answer in short bursts. Try 8977, 11184 or 13276 kHz in the evening. Columns: system, registration, flight, label, text; or the ground station and what happened."
                    } else if id == "uat" {
                        "Listening… aircraft send about once a second. Each one is listed here when first heard; all of them are on the map and in the aircraft list. Columns: system (UAT, or TIS-B and ADS-R for relayed traffic), address, callsign, altitude. Ground stations' text reports show as FIS-B lines: kind, place, time, text; their weather radar and airspace shapes go on the map."
                    } else if id == "timesig" {
                        "Listening… a time appears once a whole minute has been heard, so allow up to two minutes. The waterfall should show one steady carrier on the centre line."
                    } else if id == "tones" {
                        "Listening… key strings appear once the keys stop; selective calls show their standard and the 5-digit code; MDC1200 and FleetSync bursts show the radio's ID."
                    } else if id == "cellscan" {
                        "Listening… a GSM cell reports about once a second. Columns: channel, offset, ppm, base station code, network, area, cell."
                    } else if id == "dsc" {
                        "Listening… ships call each other and coast stations now and then; distress alerts are rare and show their position on the map."
                    } else if id == "sarsat" {
                        "Listening… a beacon sends a half-second burst every 50 s when on, or one burst for a self-test. Most days there is nothing to hear."
                    } else if id == "iridium" {
                        "Listening… each satellite overhead sends a ring alert to one of its 48 spot beams every 90 ms, so with sky in view something shows within seconds. Bursts are 25 kHz wide and drift up to ±36 kHz with the satellite's motion."
                    } else if id == "lora" {
                        "Listening… mesh nodes send node info every few hours and positions every 15–30 min; messages whenever someone writes. LoRa APRS stations send every few minutes."
                    } else {
                        "Listening… APRS stations send every few minutes. An outdoor 2 m antenna helps a lot."
                    };
                    waiting(ui, hint);
                }
                if id == "lora" && !st.lora.is_null() {
                    let n = |k: &str| st.lora[k].as_u64().unwrap_or(0);
                    let mut line = format!("Heard {} LoRa packets on this preset", n("packets"));
                    if n("damaged") + n("bad_header") > 0 {
                        line += &format!(" · {} too weak or damaged to read", n("damaged") + n("bad_header"));
                    }
                    if n("other_sync") > 0 {
                        line += &format!(" · {} from another LoRa network or preset", n("other_sync"));
                    }
                    ui.label(RichText::new(line).color(theme::TEXT_DIM));
                    // Preambles found but headers unreadable: almost always the radio's clock, not the signal.
                    if n("bad_header") >= 3 && n("bad_header") * 2 >= n("packets") {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Packets are heard but their headers cannot be read: the radio is most likely off frequency. A dongle without a TCXO can be 20–50 ppm out, which at 869 MHz is a third of a narrow 62.5 kHz channel.").color(theme::WARN));
                            open_calibrate |= ui.button("Calibrate…").on_hover_text("Measure the radio's error against a phone mast and keep the correction for this dongle").clicked();
                        });
                    }
                }
                if id == "lora" && no_mesh_keys {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("No mesh channel keys yet: messages show only as \"encrypted\". Add the public channels (or your own) to read them.").color(theme::WARN));
                        open_keys |= ui.button("🔑  Decryption keys").clicked();
                    });
                }
                if matches!(id, "acars" | "hfdl") {
                    ui.horizontal(|ui| {
                        ui.label("Filter");
                        ui.add(egui::TextEdit::singleline(&mut st.filter).hint_text("registration, flight or ICAO address").desired_width(220.0))
                            .on_hover_text("Show only messages whose registration, flight or aircraft address contains this");
                        ui.checkbox(&mut st.show_link_level, "Show link-level messages")
                            .on_hover_text("Acknowledgements and link housekeeping (labels _d, Q0, SQ) are hidden by default; turn this on to see them");
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut alert_on, "Alert on keywords")
                            .on_hover_text("Raise a notice and an MQTT alert when a message's text contains one of these whole words (any case)");
                        ui.add_enabled(alert_on, egui::TextEdit::singleline(&mut alert_words).hint_text("comma-separated keywords").desired_width(360.0))
                            .on_hover_text("Comma-separated; a keyword may hold spaces or hyphens (severe weather, pan-pan)");
                    });
                }
                if id == "cubesat" {
                    ui.horizontal(|ui| {
                        ui.label("Satellite");
                        ui.add(egui::TextEdit::singleline(&mut st.sat).hint_text("name, e.g. Suomi 100").desired_width(220.0))
                            .on_hover_text("Put this name on the frames received from now on");
                    });
                    st.satnogs.ui(ui, &st.sat);
                    sat_doppler = ui
                        .checkbox(&mut st.sat_doppler, "Correct the Doppler shift in the decoder")
                        .on_hover_text("The decoder takes out the Doppler shift of the satellite picked in the Map's Satellites view, from its orbit and your location, while the radio stays on the downlink. Use this or Track Doppler in the Map, not both. Tune the downlink first; after retuning, turn this off and on again.")
                        .changed();
                }
                let f = st.filter.trim().to_uppercase();
                let hide_link = matches!(id, "acars" | "hfdl") && !st.show_link_level;
                let copies = matches!(id, "acars" | "hfdl").then_some(&self.acars_copies);
                // Pick out phone numbers in the message decoders the item names (pager, ACARS, and
                // SMS over trunked radio); the ham text modes rarely carry them, so leave them be.
                let phones = matches!(id, "pager" | "acars" | "hfdl" | "tetra" | "digital" | "stdc");
                for (t, line, raw) in st.log.iter().filter(|(_, _, p)| {
                    let text_ok = !matches!(id, "acars" | "hfdl") || f.is_empty() || ["reg", "flight", "icao"].iter().any(|k| p[k].as_str().is_some_and(|v| v.to_uppercase().contains(&f)));
                    text_ok && !(hide_link && sdr_ch_acars::message::is_link_level(p["label"].as_str().unwrap_or("")))
                }) {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(ago(*t)).small().color(theme::TEXT_DIM));
                        theme::copy_json(ui, raw);
                        map_button(ui, row_pos(raw, &st.stations), &mut st.map_goto);
                        let mut text = egui::Label::new(RichText::new(line).monospace());
                        if pickable {
                            text = text.sense(egui::Sense::click());
                        }
                        let calls = if matches!(id, "ft8" | "js8" | "wspr" | "aprs" | "skimmer" | "psk" | "rtty" | "freedv") { super::calllookup::calls_in(raw) } else { Vec::new() };
                        let calls = if super::calllookup::url(&lookup, "").is_some() { calls } else { Vec::new() };
                        let tip = |ui: &mut egui::Ui| {
                            if pickable {
                                ui.label("Click to reply to this station");
                            }
                            if !calls.is_empty() {
                                ui.label("Right-click to look up the callsign");
                            }
                            ui.label(serde_json::to_string_pretty(raw).unwrap_or_default());
                        };
                        let r = ui.add(text).on_hover_ui(tip);
                        if !calls.is_empty() {
                            r.context_menu(|ui| super::calllookup::menu(ui, &lookup, &calls));
                        }
                        if r.clicked() {
                            picked = Some(raw.clone());
                            st.tab = DecTab::Send;
                        }
                        if let Some(by) = copies.map(|c| c.heard_by(raw)).filter(|by| by.len() > 1) {
                            ui.label(RichText::new(format!("heard by {}", by.join(", "))).small().color(theme::TEXT_DIM))
                                .on_hover_text("The same message came from several of your receivers (radio tabs, a Pi node, or ACARS and VDL2) within a minute; it is listed once.");
                        }
                        if phones {
                            for ph in sdr_dsp::phone::scan(line) {
                                let kind = ph.line.map_or(String::new(), |l| format!(" · {l}"));
                                ui.label(RichText::new("📞").small()).on_hover_text(format!(
                                    "{}\nnational {}  ({}{})\nThe number tells only its country and how it groups, never where the phone is.",
                                    ph.e164, ph.national, ph.region, kind
                                ));
                            }
                        }
                    });
                }
            }
        });
        if matches!(id, "acars" | "hfdl") {
            self.prefs.acars_alerts.on = alert_on;
            self.prefs.acars_alerts.words = alert_words;
        }
        if let Some(_p) = picked {
            #[cfg(not(target_arch = "wasm32"))]
            self.tx_pick(&_p);
        }
        if open_keys {
            self.keys.show = true;
        }
        if open_calibrate {
            self.rig.calibrate.open = true;
        }
        if sat_doppler {
            self.send_cubesat_doppler();
        }
        if let Some((name, key)) = key_change {
            self.set_key(name, key);
        }
        if let Some(k) = own_toggle {
            // Toggle membership: starring creates the tally, unstarring deletes it (and its history).
            if self.prefs.own_devices.remove(&k).is_none() {
                let label = k.split_once(' ').map_or_else(|| k.clone(), |(_, r)| r.to_string());
                self.prefs.own_devices.insert(k, OwnDevice { label, ..Default::default() });
            }
            self.save_prefs();
        }
        if let Some(on) = follower_set {
            self.prefs.tpms_follower = on;
            // Make a stable salt the first time it is turned on, so a sensor keeps one code.
            if on && self.prefs.tpms_salt.is_empty() {
                let mut s = [0u8; 32];
                getrandom::fill(&mut s).expect("no random source");
                self.prefs.tpms_salt = s.iter().map(|b| format!("{b:02x}")).collect();
            }
            self.save_prefs();
            // Restart the ISM decoder so it uses (or drops) the stable tyre-sensor hash.
            if self.rig.dec.running == Some("ism") {
                self.start_decoder("ism");
            }
        }
    }

    /// The Signal tab of a device list: the picked device's pulses or bits, and the transmissions
    /// no decoder understood, grouped by kind.
    fn device_signal(&mut self, ui: &mut egui::Ui, id: &str) {
        let now = self.now;
        let ago = |t: f64| clock(now, t);
        let ai_cfg = self.ai_ready().then(|| self.ai_config());
        let dial = self.decoder_dial();
        // From the "Not decoded yet" list: a decoder to start, or a Markdown overview to save.
        let (mut start, mut export): (Option<&'static str>, Option<String>) = (None, None);
        let mut bench: Option<String> = None;
        let st = &mut self.rig.dec;
        let picked = st.devices.values().any(|d| d.kind == id && st.patterns.selected.as_deref() == Some(format!("dev {} {}", d.protocol, d.id).as_str()));
        if !picked && st.raw.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Pick a device in the Table to see its pulses or bits. Transmissions no decoder understood show here too.").color(theme::TEXT_DIM));
                if ui.button("Go to the Table").clicked() {
                    st.tab = DecTab::Table;
                }
            });
        }
        if let Some(d) = st.devices.values().filter(|d| d.kind == id).find(|d| st.patterns.selected.as_deref() == Some(format!("dev {} {}", d.protocol, d.id).as_str())) {
            let key = format!("dev {} {}", d.protocol, d.id);
            ui.label(RichText::new(format!("{} {} · {}", d.protocol, d.id, readings(&d.last))).strong());
            super::pattern::detail(ui, &mut st.patterns, &key, &d.last, d.count as usize, dial, ai_cfg.clone());
        }
        if !st.raw.is_empty() && theme::fold(ui, "Not decoded yet", "Transmissions no decoder understood, grouped by kind. Click one to see its pulses and ask the AI what it could be.") {
            if ui.button("📝  Export all").on_hover_text("Save every group as one Markdown overview (timings, bits, frequency) to give to an AI yourself. Nothing is sent anywhere.").clicked() {
                export = Some(raw_markdown(&st.raw, dial, now));
            }
            // (description, newest time, count, newest payload), newest group first.
            let mut groups: Vec<(String, f64, usize, &Value)> = Vec::new();
            for (t, r) in &st.raw {
                let d = raw_kind(r, dial);
                match groups.iter_mut().find(|g| g.0 == d) {
                    Some(g) => g.2 += 1,
                    None => groups.push((d, *t, 1, r)),
                }
            }
            for (d, t, n, r) in groups.iter().take(15) {
                // Thousands of numbers: put together only on hover.
                let detail = |ui: &mut egui::Ui| {
                    ui.label(match r["frame"]["hex"].as_str() {
                        Some(hex) => format!("Newest frame, hex:\n{hex}"),
                        None => format!(
                            "Pulse and gap lengths in µs:\n{}",
                            r["pulses_us"].as_array().map(|p| p.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ")).unwrap_or_default()
                        ),
                    });
                };
                let open = st.patterns.selected.as_deref() == Some(d.as_str());
                if ui.selectable_label(open, format!("{} {}  ·  {n}×  ·  {d}", if open { "⏷" } else { "⏵" }, ago(*t))).on_hover_ui(detail).clicked() {
                    st.patterns.selected = (!open).then(|| d.clone());
                }
                if open {
                    if let Some((what, decoder)) = likely(&r["frame"], dial.map(|f| f + r["freq_hz"].as_f64().unwrap_or(0.0))) {
                        let title = def(decoder).map_or(decoder, |d| d.title);
                        if ui.button(format!("▶  Start the {title} decoder")).on_hover_text(format!("Its bit rate, coding and frequency match {what}, which this decoder does not read.")).clicked() {
                            start = Some(decoder);
                        }
                    }
                    if ui.button("🔧  Open in the workbench").on_hover_text("Line up this group's messages, decode their bits step by step, name the fields and find the checksum").clicked() {
                        bench = Some(d.clone());
                    }
                    super::pattern::detail(ui, &mut st.patterns, d, r, *n, dial, ai_cfg.clone());
                }
            }
        }
        if let Some(id) = start {
            self.start_decoder(id);
        }
        if let Some(g) = bench {
            self.open_workbench(g);
        }
        if let Some(md) = export {
            match crate::platform::save_file("undecoded-signals.md", md.as_bytes()) {
                Ok(Some(at)) => self.toast(format!("Saved {at}"), false),
                Ok(None) => {}
                Err(e) => self.toast(e, true),
            }
        }
    }
}

/// "1 device", "4 devices".
fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// A waiting or empty state in one line: its first sentence, all of it on hover.
pub(crate) fn waiting(ui: &mut egui::Ui, text: &str) {
    let line = super::catalogue::summary(text);
    let r = ui.label(RichText::new(line).color(theme::TEXT_DIM));
    if line.len() < text.len() {
        r.on_hover_text(text);
    }
}

/// Great-circle distance between two (lat, lon) points in degrees.
pub(crate) fn distance_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, la2) = (a.0.to_radians(), b.0.to_radians());
    let h = ((la2 - la1) / 2.0).sin().powi(2)
        + la1.cos() * la2.cos() * ((b.1 - a.1).to_radians() / 2.0).sin().powi(2);
    2.0 * 6371.0 * h.sqrt().min(1.0).asin()
}

/// The latest ACARS/VDL2 lines (newest first) of an aircraft: same ICAO address, same flight as
/// its callsign, or a registration that VDL2 tied to that address.
// shortcut: ACARS flight ids use IATA airline codes (SK1234) and ADS-B callsigns ICAO ones (SAS1234); they only match when equal, or through the registration.
/// One line for a `vor` reading.
fn vor_line(p: &Value) -> String {
    let ident = p["ident"].as_str().filter(|s| !s.is_empty()).map_or(String::new(), |s| format!(" {s}"));
    let ddm = p["ddm"].as_f64().unwrap_or(0.0);
    // ICAO: 90 Hz predominates left of the localizer course (seen on approach) and above the glide path.
    let steer = |plus: &str, minus: &str, on: &str| if ddm.abs() < 0.005 { on.to_string() } else if ddm > 0.0 { plus.to_string() } else { minus.to_string() };
    match p["type"].as_str() {
        Some("vor") => format!(
            "VOR{ident} · radial {:.0}° FROM the station · quality {:.0} %",
            p["radial"].as_f64().unwrap_or(0.0),
            100.0 * p["quality"].as_f64().unwrap_or(0.0)
        ),
        Some("localizer") => format!("Localizer{ident} · DDM {ddm:+.3} · {}", steer("fly right", "fly left", "on course")),
        Some("glideslope") => format!("Glideslope{ident} · DDM {ddm:+.3} · {}", steer("fly down", "fly up", "on the glide path")),
        _ => "No VOR or ILS heard yet".into(),
    }
}

pub(crate) fn acars_for<'a>(
    logs: impl Iterator<Item = &'a (f64, String, Value)> + Clone,
    icao: &str,
    callsign: Option<&str>,
) -> Vec<&'a str> {
    let acars = logs.filter(|(_, _, p)| p["label"].is_string());
    let regs: Vec<&str> = acars
        .clone()
        .filter(|(_, _, p)| p["icao"] == icao)
        .filter_map(|(_, _, p)| p["reg"].as_str())
        .collect();
    acars
        .filter(|(_, _, p)| {
            p["icao"] == icao
                || callsign.is_some_and(|c| !c.is_empty() && p["flight"] == c)
                || p["reg"]
                    .as_str()
                    .is_some_and(|r| !r.is_empty() && regs.contains(&r))
        })
        .map(|(_, line, _)| line.as_str())
        .take(3)
        .collect()
}

/// DAB: the transmitters heard (TII), announcements and service following, as plain lines.
fn dab_ensemble_data(ui: &mut egui::Ui, ens: &Value) {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let mut lines = Vec::new();
    let tii: Vec<String> = list(&ens["tii"])
        .iter()
        .map(|t| format!("{}/{} ({} dB)", t["main"], t["sub"], t["level_db"]))
        .collect();
    if !tii.is_empty() {
        lines.push(format!("Transmitters (main/sub ID): {}", tii.join(", ")));
    }
    for a in list(&ens["announcements_on"]) {
        lines.push(format!("Announcement now: {} (cluster {}, sub-channel {})", a["type"].as_str().unwrap_or("?"), a["cluster"], a["subch"]));
    }
    for s in list(&ens["services"]) {
        let name = s["label"].as_str().unwrap_or("?");
        let join = |k: &str| list(&s[k]).iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>().join(", ");
        for (k, what) in [("announcements", "announcements"), ("apps", "data")] {
            let v = join(k);
            if !v.is_empty() {
                lines.push(format!("{name} {what}: {v}"));
            }
        }
        let also: Vec<String> = list(&s["also_in"]).iter().filter_map(|e| e.as_u64()).map(|e| format!("{e:04X}")).collect();
        if !also.is_empty() {
            lines.push(format!("{name} also in ensembles {}", also.join(", ")));
        }
    }
    for l in list(&ens["links"]) {
        let ids: Vec<String> = list(&l["ids"]).iter().filter_map(|e| e.as_u64()).map(|e| format!("{e:04X}")).collect();
        lines.push(format!(
            "Linked set {:03X}{}: {:04X} = {}",
            l["lsn"].as_u64().unwrap_or(0),
            if l["active"] == true { " (active)" } else { "" },
            l["key"].as_u64().unwrap_or(0),
            ids.join(", ")
        ));
    }
    for f in list(&ens["frequencies"]) {
        let mhz: Vec<String> = list(&f["mhz"]).iter().filter_map(|m| m.as_f64()).map(|m| format!("{m:.3}")).collect();
        lines.push(format!("{} {:04X}: {} MHz", f["kind"].as_str().unwrap_or("?"), f["id"].as_u64().unwrap_or(0), mhz.join(", ")));
    }
    if lines.is_empty() {
        return;
    }
    egui::CollapsingHeader::new("Ensemble data")
        .id_salt("dab-ensemble-data")
        .show(ui, |ui| {
            for l in lines {
                ui.label(RichText::new(l).small().color(theme::TEXT_DIM));
            }
        })
        .header_response
        .on_hover_text("Transmitter IDs heard in the null symbol (TII; no transmitter list is included), announcements, and where the same stations are on other ensembles or FM.");
}

/// "21.4 °C · 56 % · battery low" (tyre sensors: "230 kPa · 21.0 °C") from an `ism` event.
fn readings(p: &Value) -> String {
    let v = &p["values"];
    let mut parts = Vec::new();
    if let Some(k) = v["pressure_kpa"].as_f64() {
        parts.push(format!("{k:.0} kPa"));
    } else if let (Some(a), Some(b)) = (v["pressure_psi_smd3ma4"].as_f64(), v["pressure_psi_nis315g3"].as_f64()) {
        parts.push(format!("{a:.1} or {b:.1} PSI"));
    }
    if let Some(t) = v["temperature_c"].as_f64() {
        parts.push(format!("{t:.1} °C"));
    }
    if let Some(h) = v["humidity"].as_f64() {
        parts.push(format!("{h:.0} %"));
    }
    if let Some(w) = v["wind_avg_m_s"].as_f64() {
        parts.push(format!("wind {w:.1} m/s"));
    }
    if let Some(r) = v["rain_mm"].as_f64() {
        parts.push(format!("rain {r:.1} mm"));
    }
    if let Some(c) = p["cmd"].as_str().filter(|c| !c.is_empty()) {
        parts.push(c.to_string());
    }
    // ISM decoders send the channel as text.
    if let Some(ch) = p["channel"].as_u64().map(|c| c.to_string()).or_else(|| p["channel"].as_str().map(str::to_string)) {
        parts.push(format!("channel {ch}"));
    }
    if v["battery_low"].as_bool() == Some(true) {
        parts.push("battery low".into());
    }
    // Every other value in words, its unit from the key's suffix ("heart_rate_bpm": 72 → "heart rate 72 bpm").
    const SHOWN: [&str; 8] = ["pressure_kpa", "pressure_psi_smd3ma4", "pressure_psi_nis315g3", "temperature_c", "humidity", "wind_avg_m_s", "rain_mm", "battery_low"];
    for (k, x) in v.as_object().into_iter().flatten().filter(|(k, _)| !SHOWN.contains(&k.as_str())) {
        parts.extend(value_words(k, x));
    }
    // Z-Wave, meters, Bluetooth, Zigbee: the decoder's own one-line summary.
    if let Some(s) = p["summary"].as_str() {
        parts.push(s.to_string());
    }
    parts.join(" · ")
}

/// One decoded value in words: a true flag by its name, a number with the unit its key ends in.
fn value_words(key: &str, x: &Value) -> Option<String> {
    const UNITS: [(&str, &str); 39] = [
        ("_ug_m3", "µg/m³"), ("_bq_m3", "Bq/m³"), ("_usv_h", "µSv/h"), ("_msv", "mSv"), ("_m_s2", "m/s²"), ("_ms2", "m/s²"), ("_m_s", "m/s"), ("_mm_h", "mm/h"), ("_kpa", "kPa"),
        ("_hpa", "hPa"), ("_psi", "PSI"), ("_bar", "bar"), ("_kwh", "kWh"), ("_va", "VA"), ("_mv", "mV"), ("_w", "W"),
        ("_v", "V"), ("_a", "A"), ("_c", "°C"), ("_f", "°F"), ("_pct", "%"), ("_ppm", "ppm"), ("_lux", "lux"),
        ("_dbm", "dBm"), ("_db", "dB"), ("_hz", "Hz"), ("_bpm", "bpm"), ("_kg", "kg"), ("_g", "g"), ("_l", "L"),
        ("_s", "s"), ("_min", "min"), ("_km", "km"), ("_cm", "cm"), ("_mm", "mm"), ("_deg", "°"), ("_ohm", "Ω"),
        ("_m3", "m³"), ("_h", "h"),
    ];
    let (name, unit) = UNITS.iter().find_map(|(s, u)| key.strip_suffix(s).map(|n| (n, *u))).unwrap_or((key, ""));
    let name = name.replace('_', " ");
    let unit = if unit.is_empty() || unit == "%" || unit.starts_with('°') { unit.to_string() } else { format!(" {unit}") };
    match x {
        Value::Bool(true) => Some(name),
        Value::Number(n) => {
            let t = format!("{:.2}", n.as_f64()?);
            Some(format!("{name} {}{unit}", t.trim_end_matches('0').trim_end_matches('.')))
        }
        Value::String(t) if !t.is_empty() => Some(format!("{name} {t}")),
        _ => None,
    }
}

/// An APRS weather report ("25.0 °C · 50 % · 990.0 hPa · wind 220° 1.8 m/s") or telemetry report
/// ("#005: Battery 1034.8 v/100 · … · on: Sun") in words; empty for other packets.
fn aprs_values(p: &Value) -> String {
    let mut parts = Vec::new();
    let w = &p["weather"];
    let f = |k: &str| w[k].as_f64();
    if let Some(t) = f("temp_c") {
        parts.push(format!("{t:.1} °C"));
    }
    if let Some(h) = f("humidity_pct") {
        parts.push(format!("{h:.0} %"));
    }
    if let Some(b) = f("pressure_hpa") {
        parts.push(format!("{b:.1} hPa"));
    }
    match (f("wind_dir_deg"), f("wind_ms")) {
        (Some(d), Some(s)) => parts.push(format!("wind {d:.0}° {s:.1} m/s")),
        (None, Some(s)) => parts.push(format!("wind {s:.1} m/s")),
        _ => {}
    }
    for (k, fmt) in [("gust_ms", "gust {} m/s"), ("rain_1h_mm", "rain {} mm/h"), ("rain_24h_mm", "{} mm in 24 h"), ("rain_midnight_mm", "{} mm since midnight"), ("snow_24h_cm", "snow {} cm"), ("luminosity_wm2", "{} W/m²")] {
        if let Some(v) = f(k) {
            parts.push(fmt.replace("{}", &format!("{v:.1}")));
        }
    }
    let t = &p["telemetry"];
    if t.is_object() {
        let num = |v: f64| format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string();
        for (i, a) in t["analog"].as_array().into_iter().flatten().enumerate() {
            if let Some(a) = a.as_f64() {
                let s = format!("{} {} {}", t["names"][i].as_str().unwrap_or(""), num(a), t["units"][i].as_str().unwrap_or(""));
                parts.push(s.trim().to_string());
            }
        }
        let on: Vec<&str> = t["on"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        match t["digital"].as_str() {
            _ if !on.is_empty() => parts.push(format!("on: {}", on.join(", "))),
            Some(d) if !d.is_empty() => parts.push(format!("bits {d}")),
            _ => {}
        }
        let title = t["title"].as_str().filter(|s| !s.is_empty()).map(|s| format!("{s} ")).unwrap_or_default();
        return format!("{title}#{}: {}", t["seq"].as_str().unwrap_or(""), parts.join(" · "));
    }
    parts.join(" · ")
}

/// A `video` event's picture (gray8 or rgb8, base64) as an image.
fn video_image(p: &Value) -> Option<egui::ColorImage> {
    let (w, h) = (
        p["width"].as_u64()? as usize,
        p["height"].as_u64()? as usize,
    );
    let px = base64(p["pixels_b64"].as_str()?)?;
    let size = [w, h];
    match p["format"].as_str()? {
        "gray8" if px.len() == w * h => Some(egui::ColorImage::from_gray(size, &px)),
        "rgb8" if px.len() == w * h * 3 => Some(egui::ColorImage::from_rgb(size, &px)),
        _ => None,
    }
}

/// A station picture's content hash, as kept in the blocked list: the first 16 bytes of its SHA-256.
pub(crate) fn art_hash(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// Standard base64 (with or without padding); `None` on any invalid character.
fn base64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let bytes = s.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for &c in bytes {
        acc = (acc << 6) | val(c)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// What an undecoded FSK frame probably is, from its bit rate, coding and carrier (Hz), and the
/// decoder that reads it. Z-Wave (ITU-T G.9959): R1 9.6 kbit/s Manchester (19.2 kchip/s when read
/// as NRZ), R2 40 kbit/s, R3 100 kbit/s; Wireless M-Bus (EN 13757-4): S mode 16.4 kbit/s
/// Manchester at 868.3 MHz, T/C mode 100 kchip/s at 868.95 MHz; the 868 MHz home automation
/// radios (tado°, MAX!, Homematic, PCA 301) and Wi-SUN (802.15.4g SFD) by rate, channel and sync word.
fn likely(f: &Value, hz: Option<f64>) -> Option<(&'static str, &'static str)> {
    let (rate, hz) = (f["bitrate"].as_f64()?, hz?);
    let manchester = f["manchester"].as_bool() == Some(true);
    let sync = f["sync"].as_str().unwrap_or("");
    let near = |mhz: &[f64]| mhz.iter().any(|m| (hz - m * 1e6).abs() < 150e3);
    let at = |r: f64| (rate / r - 1.0).abs() < 0.06;
    const ZWAVE: [f64; 6] = [868.40, 868.42, 869.85, 908.40, 908.42, 916.00];
    if near(&[868.95]) && at(100e3) && !manchester {
        Some(("Wireless M-Bus T/C mode (a utility meter)", "wmbus"))
    } else if near(&[868.30]) && at(16.384e3) && manchester {
        Some(("Wireless M-Bus S mode (a utility meter)", "wmbus"))
    } else if near(&ZWAVE) && ((at(9.6e3) && manchester) || (at(19.2e3) && !manchester)) {
        Some(("Z-Wave R1 (9.6 kbit/s)", "zwave"))
    } else if near(&ZWAVE) && at(40e3) && !manchester {
        Some(("Z-Wave R2 (40 kbit/s)", "zwave"))
    } else if near(&ZWAVE) && at(100e3) && !manchester {
        Some(("Z-Wave R3 (100 kbit/s)", "zwave"))
    } else if near(&[868.30, 868.32]) && at(50e3) && matches!(sync, "D391" | "A723" | "A722") {
        Some(("tado° (868 MHz home automation)", "homeauto"))
    } else if near(&[868.30]) && at(10e3) && matches!(sync, "C626" | "E9CA") {
        Some(("eQ-3 MAX! or Homematic (868 MHz home automation)", "homeauto"))
    } else if near(&[868.95]) && at(6.631e3) {
        Some(("ELV PCA 301 (868 MHz home automation)", "homeauto"))
    } else if (863e6..870e6).contains(&hz) && (at(50e3) || at(100e3) || at(150e3)) && matches!(sync, "904E" | "7A0E") {
        Some(("Wi-SUN / IEEE 802.15.4g (a smart meter or street light)", "wisun"))
    } else {
        None
    }
}

/// Every undecoded group as one Markdown overview to give to an AI by hand: what was measured,
/// how often, and the numbers (the same ones "Ask the AI" sends). `dial`: the receiver, Hz.
fn raw_markdown(raw: &Raw, dial: Option<f64>, now: f64) -> String {
    let mut groups: Vec<(String, f64, usize, &Value)> = Vec::new();
    for (t, r) in raw {
        let d = raw_kind(r, dial);
        match groups.iter_mut().find(|g| g.0 == d) {
            Some(g) => g.2 += 1,
            None => groups.push((d, *t, 1, r)),
        }
    }
    let mut md = String::from("# Undecoded radio transmissions\n\n");
    md += &format!(
        "Heard by RustSDR's 315/433/868 MHz decoder{} (receive-only). {} transmissions in {} groups that none of its decoders understood. \
         For each group: what kind of device it is likely to be, how its bits are laid out, and what its fields mean where they can be read. \
         Pulse lengths are in µs, alternating carrier on and off; FSK frames are the bytes after the sync word.\n",
        dial.map_or(String::new(), |f| format!(" tuned to {:.4} MHz", f / 1e6)),
        raw.len(),
        groups.len()
    );
    for (i, (d, t, n, r)) in groups.iter().enumerate() {
        let carrier = dial.map(|f| f + r["freq_hz"].as_f64().unwrap_or(0.0));
        md += &format!("\n## {}. {d}\n\n", i + 1);
        md += &format!("- Heard {n}×, the last {:.0} s before this export\n", (now - t).max(0.0));
        if let Some(f) = carrier {
            md += &format!("- Carrier {:.4} MHz\n", f / 1e6);
        }
        if let Some((what, _)) = likely(&r["frame"], carrier) {
            md += &format!("- Bit rate, coding and frequency match {what}\n");
        }
        md += &format!("\n```json\n{}\n```\n", serde_json::to_string_pretty(&super::pattern::measurements(r, *n)).unwrap_or_default());
    }
    md
}

/// One line describing an undecoded 433/868 MHz burst, the same for repeats of one kind of device;
/// what it probably is when its rate, coding and frequency say so. `dial`: the receiver, Hz.
pub(crate) fn raw_kind(r: &Value, dial: Option<f64>) -> String {
    let f = &r["frame"];
    if let Some(rate) = f["bitrate"].as_f64() {
        let bytes = f["hex"].as_str().map_or(0, |h| h.len() / 2);
        let coding = if f["manchester"].as_bool() == Some(true) { "Manchester" } else { "NRZ" };
        let hint = likely(f, dial.map(|d| d + r["freq_hz"].as_f64().unwrap_or(0.0))).map_or(String::new(), |(what, _)| format!(" · probably {what}"));
        // Lengths vary with repeats and noise at the end: bucket them so one device stays one line.
        return format!("FSK {:.1} kbit/s {coding} · sync {} · ~{} bytes{hint}", rate / 1e3, f["sync"].as_str().unwrap_or("?"), (bytes + 4) / 8 * 8);
    }
    let n = r["pulses_us"].as_array().map_or(0, |p| p.len());
    let guess = r["guess"][0]["protocol"].as_str().filter(|_| r["guess"][0]["score"].as_u64().unwrap_or(0) >= 80);
    match guess {
        Some(g) => format!("pulses · {n} · close to {g}, but its checks failed"),
        None => format!("pulses · {n} · unknown pattern"),
    }
}

/// A receiver as a decoder needs it: everything from listening that could hide or bend the signal
/// (squelch, tone squelch, notches, noise reduction, manual gain, sync AM, subcarriers, digital
/// mute) back to its default; only the listener's own preferences kept.
pub(crate) fn decoder_receiver(old: &sdr_ch_radio::Settings) -> sdr_ch_radio::Settings {
    sdr_ch_radio::Settings {
        volume: old.volume,
        deemphasis_us: old.deemphasis_us,
        cw_pitch_hz: old.cw_pitch_hz,
        ..Default::default()
    }
}

/// One line of the JS8 list: SNR, DT (the time offset in seconds, as JS8Call shows it), offset, text.
fn js8_line(p: &Value, text: &str) -> String {
    let dt = p["dt"].as_f64().map_or("    ".into(), |d| format!("{d:>4.1}"));
    format!("{:>+5.0} dB  {dt}  {:>5.0} Hz  {text}", p["snr"].as_f64().unwrap_or(0.0), p["freq_hz"].as_f64().unwrap_or(0.0))
}

/// A sonde telemetry event as a Chasemapper/horus_udp `PAYLOAD_SUMMARY` object, or `None` when the
/// sonde has no fix. `secs` is the UTC second-of-day source (Unix seconds). Speed is km/h; unknown
/// speed and heading are -1, the horus_udp convention. Temperature, battery and sats are added only
/// when present.
#[cfg(any(not(target_arch = "wasm32"), test))]
fn payload_summary(p: &Value, secs: u64) -> Option<Value> {
    let (lat, lon) = (p["lat"].as_f64()?, p["lon"].as_f64()?);
    let model = p["model"].as_str().unwrap_or("");
    let mut msg = json!({
        "type": "PAYLOAD_SUMMARY",
        "callsign": p["serial"].as_str().unwrap_or("SONDE"),
        "latitude": lat,
        "longitude": lon,
        "altitude": p["alt_m"].as_f64().unwrap_or(0.0),
        "speed": p["speed_ms"].as_f64().map_or(-1.0, |v| v * 3.6),
        "heading": -1.0,
        "ascent_rate": p["climb_ms"].as_f64().unwrap_or(0.0),
        // The sonde's own time when it sent one, else the receiver's clock.
        "time": p["extra"]["time_utc"].as_str().map(str::to_owned).unwrap_or_else(|| format!("{:02}:{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60, secs % 60)),
        "comment": model,
        "model": model,
    });
    for (k, v) in [("temp", &p["temperature_c"]), ("batt", &p["battery_v"]), ("sats", &p["sats"])] {
        if !v.is_null() {
            msg[k] = v.clone();
        }
    }
    Some(msg)
}

/// The in-app notice for a decoded SAME/EAS payload: the alert's own one-line summary (event name,
/// affected areas and valid time), or `None` for the end-of-message and anything not an alert.
fn same_notice(p: &Value) -> Option<String> {
    (p["type"] == "alert").then(|| p["summary"].as_str()).flatten().map(|s| format!("EAS alert: {s}"))
}

/// Why a mesh message cannot be read, in words: direct messages are end-to-end encrypted between
/// two nodes, and a channel message needs that channel's key.
fn mesh_unreadable(p: &serde_json::Value) -> Option<String> {
    let direct = "direct message: end-to-end encrypted, only the two nodes can read it";
    match (p["network"].as_str()?, p["kind"].as_str()?) {
        ("meshcore", "txt_msg") => Some(direct.into()),
        ("meshtastic", "encrypted") if p["to"] != "broadcast" => Some(direct.into()),
        (_, "encrypted") => Some(format!("channel message on channel hash {}: none of your saved keys fits it", p["channel_hash"])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    /// Direct messages and channels without a key say why they cannot be read; read ones say nothing.
    #[test]
    fn mesh_unreadable_says_why() {
        use serde_json::json;
        let why = |p| super::mesh_unreadable(&p).unwrap_or_default();
        assert!(why(json!({"network": "meshcore", "kind": "txt_msg"})).starts_with("direct message"));
        assert!(why(json!({"network": "meshtastic", "kind": "encrypted", "to": "Node #2"})).starts_with("direct message"));
        assert!(why(json!({"network": "meshcore", "kind": "encrypted", "channel_hash": 216})).contains("216"));
        assert!(why(json!({"network": "meshtastic", "kind": "encrypted", "to": "broadcast", "channel_hash": 8})).contains("channel hash 8"));
        assert_eq!(why(json!({"network": "meshcore", "kind": "advert"})), "");
    }

    /// Three channels starting on different lines: the composite covers the lines all three have,
    /// each pixel from its own line.
    /// A decoded SAME/EAS alert becomes a notice; the end-of-message does not.
    #[test]
    fn same_alert_makes_a_notice() {
        let alert = serde_json::json!({ "type": "alert", "event": "TOR", "event_name": "Tornado Warning",
            "summary": "Tornado Warning (WXR) · 2 areas · valid 0h30 · issued day 142 17:37Z · KCLE/NWS" });
        assert_eq!(super::same_notice(&alert).unwrap(), "EAS alert: Tornado Warning (WXR) · 2 areas · valid 0h30 · issued day 142 17:37Z · KCLE/NWS");
        assert!(super::same_notice(&serde_json::json!({ "type": "eom" })).is_none());
    }

    /// `own_heard` tallies only a device the user marked, one hour-of-day slot per hearing; an
    /// unmarked device is never added, so nothing is tracked until the user stars it.
    #[test]
    fn own_tally_counts_only_marked_devices() {
        let mut own = std::collections::BTreeMap::new();
        own.insert("ism ev1527 A5C3E".to_string(), super::OwnDevice { label: "ev1527 A5C3E".into(), ..Default::default() });
        for t in [1_700_000_000.0, 1_700_003_600.0, 1_700_086_400.0] {
            super::own_heard(&mut own, "ism ev1527 A5C3E", t);
            super::own_heard(&mut own, "ism pt2262 00999", t); // not starred
        }
        let o = &own["ism ev1527 A5C3E"];
        assert_eq!(o.hours.iter().sum::<u32>(), 3, "one slot bumped per hearing");
        assert_eq!(o.last, 1_700_086_400.0);
        assert!(!own.contains_key("ism pt2262 00999"), "an unmarked device is never tracked");
    }

    #[test]
    fn composite_lines_channels_up() {
        let w = 4;
        // Channel k's pixel on line l is 10·k + l; channel 0 starts on line 2, 1 on 0, 2 on 1.
        let ch = |k: u8, first: u64, n: u64| (first, (first..first + n).flat_map(|l| [10 * k + l as u8; 4]).collect::<Vec<u8>>());
        let (a, b, c) = (ch(0, 2, 5), ch(1, 0, 6), ch(2, 1, 5));
        let (first, rgb) = super::composite(w, [(a.0, &a.1), (b.0, &b.1), (c.0, &c.1)]).unwrap();
        assert_eq!(first, 2);
        assert_eq!(rgb.len(), 4 * w * 3, "lines 2 to 5");
        for (y, row) in rgb.chunks(w * 3).enumerate() {
            let l = 2 + y as u8;
            assert_eq!(&row[..3], [l, 10 + l, 20 + l]);
        }
        // No line in common: none.
        assert!(super::composite(w, [(0, &a.1[..4]), (5, &b.1[..4]), (0, &c.1[..4])]).is_none());
    }

    #[test]
    fn turning_reverses_rows_and_columns() {
        // 2×2 RGB: pixels 1, 2 / 3, 4.
        let mut rgb: Vec<u8> = (1..=4).flat_map(|v| [v, 10 * v, 100 + v]).collect();
        super::flip_rgb(&mut rgb);
        let want: Vec<u8> = (1..=4).rev().flat_map(|v| [v, 10 * v, 100 + v]).collect();
        assert_eq!(rgb, want);
    }

    #[test]
    fn clip_halves_pair_into_per_second_shares() {
        let mut st = super::DecoderState::default();
        // One lone half-second report waits for its pair: nothing kept yet.
        st.note_clip(0.01);
        assert!(st.clips.is_empty());
        // Its pair makes one per-second share: the mean of the two halves.
        st.note_clip(0.03);
        assert_eq!(st.clips.len(), 1);
        assert!((st.clips[0] - 0.02).abs() < 1e-6);
        assert_eq!(st.overload(), (true, 0.02)); // 1 of 1 second over 0.2 %
    }

    /// A composite laid on the map along a known pass: its middle column lands under the
    /// satellite at each line's own scan time, though the channels started on different lines.
    #[test]
    fn composite_centre_column_follows_the_ground_track() {
        let sat = &sdr_sat::parse_tle(
            "ISS (ZARYA)\n1 25544U 98067A   08264.51782528 -.00002182  00000-0 -11606-4 0  2927\n2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.72125391563537",
        )[0];
        let t0 = sat.epoch_unix();
        let at = |line: u64| t0 + line as f64 * 0.2;
        let mut st = super::DecoderState::default();
        for (c, first) in [("64", 0u64), ("65", 16), ("66", 8)] {
            let n = 200;
            st.wx.insert(c.into(), (1568, vec![0; 1568 * n as usize]));
            st.wx_first.insert(c.into(), first);
            st.wx_times.insert(c.into(), (first..first + n).map(at).collect());
        }
        st.wx_show = Some("123".into());
        let ((x0, x1), half, times) = st.wx_scan().unwrap();
        assert_eq!(times.len(), 184, "lines 16 to 200, the red channel's from its 17th row");
        for (y, &t) in times.iter().enumerate().step_by(37) {
            let mid = sat.scan_line(t, &[f64::from(2.0 * ((x0 + x1) / 2.0 - x0) / (x1 - x0) - 1.0)], half)[0].unwrap();
            let g = sat.position(at(16 + y as u64)).unwrap();
            let km = 6371.0 * ((mid.0 - g.lat).to_radians().powi(2) + ((mid.1 - g.lon).to_radians() * g.lat.to_radians().cos()).powi(2)).sqrt();
            assert!(km < 2.0, "line {y}: {km} km off the track");
        }
    }

    #[test]
    fn chasemapper_payload_summary_maps_fields() {
        let p = serde_json::json!({ "model": "RS41", "serial": "P2740387", "lat": 55.7, "lon": 12.5, "alt_m": 18000.0, "speed_ms": 10.0, "climb_ms": 4.5, "temperature_c": -55.0, "sats": 8 });
        let m = super::payload_summary(&p, 12 * 3600 + 34 * 60 + 56).unwrap();
        assert_eq!(m["type"], "PAYLOAD_SUMMARY");
        assert_eq!(m["callsign"], "P2740387");
        assert_eq!(m["latitude"], 55.7);
        assert!((m["speed"].as_f64().unwrap() - 36.0).abs() < 1e-9); // 10 m/s -> 36 km/h
        assert_eq!(m["time"], "12:34:56");
        let mut own = p.clone();
        own["extra"] = serde_json::json!({ "time_utc": "01:02:03" });
        assert_eq!(super::payload_summary(&own, 12 * 3600 + 34 * 60 + 56).unwrap()["time"], "01:02:03", "the sonde's own time wins");
        assert_eq!(m["temp"], -55.0);
        assert_eq!(m["sats"], 8);
        assert!(m.get("batt").is_none(), "absent fields are omitted");
        // No position (encrypted sonde): nothing to send.
        assert!(super::payload_summary(&serde_json::json!({ "serial": "X", "model": "RS41" }), 0).is_none());
    }

    #[test]
    fn undecoded_frames_name_z_wave_and_export_as_markdown() {
        let frame = |rate: f64, manchester: bool| serde_json::json!({ "bitrate": rate, "manchester": manchester, "sync": "5555", "hex": "F0A1B2C3" });
        let eu = Some(868.42e6);
        assert_eq!(super::likely(&frame(9.5e3, true), eu).unwrap().1, "zwave");
        assert_eq!(super::likely(&frame(19.1e3, false), eu).unwrap().0, "Z-Wave R1 (9.6 kbit/s)");
        assert_eq!(super::likely(&frame(40e3, false), Some(908.42e6)).unwrap().0, "Z-Wave R2 (40 kbit/s)");
        assert_eq!(super::likely(&frame(100e3, false), Some(868.95e6)).unwrap().1, "wmbus");
        let synced = |rate: f64, sync: &str| serde_json::json!({ "bitrate": rate, "manchester": false, "sync": sync });
        assert_eq!(super::likely(&synced(50e3, "A723"), Some(868.32e6)).unwrap().1, "homeauto");
        assert_eq!(super::likely(&synced(10e3, "E9CA"), Some(868.3e6)).unwrap().1, "homeauto");
        assert_eq!(super::likely(&synced(100e3, "904E"), Some(866.3e6)).unwrap().1, "wisun");
        assert!(super::likely(&synced(100e3, "904E"), Some(433.92e6)).is_none());
        assert!(super::likely(&synced(50e3, "1234"), Some(868.32e6)).is_none());
        // Wrong rate, wrong place, or no frequency: no guess.
        assert!(super::likely(&frame(126.9e3, false), eu).is_none());
        assert!(super::likely(&frame(9.6e3, true), Some(433.92e6)).is_none());
        assert!(super::likely(&frame(9.6e3, true), None).is_none());

        let mut raw = super::Raw::new();
        raw.push_back((1.0, serde_json::json!({ "frame": frame(9.6e3, true), "freq_hz": 0.0, "fsk": true })));
        raw.push_back((2.0, serde_json::json!({ "frame": frame(9.6e3, true), "freq_hz": 0.0, "fsk": true })));
        raw.push_back((3.0, serde_json::json!({ "pulses_us": [400, 800, 400, 1200], "freq_hz": 0.0 })));
        let md = super::raw_markdown(&raw, eu, 10.0);
        assert!(md.contains("3 transmissions in 2 groups"), "{md}");
        assert!(md.contains("## 1. FSK 9.6 kbit/s Manchester · sync 5555 · ~8 bytes · probably Z-Wave R1"), "{md}");
        assert!(md.contains("Heard 2×, the last 9 s before"), "{md}");
        assert!(md.contains("## 2. pulses · 4 · unknown pattern"), "{md}");
        assert_eq!(md.matches("```json").count(), 2);
    }

    #[test]
    fn wide_channels_fit_beside_the_centre_spike() {
        // BLE (2 MHz) does not fit beside the spike at 4 MS/s, so the radio goes to 8 MS/s where a HackRF can.
        let clear = crate::app::SPIKE_CLEAR_HZ;
        for bw in [2e6, 1.728e6, 200e3] {
            let rate = super::rate_beside_spike(bw);
            let (side, half) = ((rate / 4.0).max(clear + bw / 2.0), rate / 2.0);
            assert!(side - bw / 2.0 >= clear && side + bw / 2.0 <= half, "{bw}");
        }
        assert!(super::rate_beside_spike(2e6) > 4e6 && super::rate_beside_spike(2e6) <= 8e6);
        assert!(super::beside_spike("dect", "3") && !super::beside_spike("dect", "band") && super::beside_spike("gnss", ""));
    }

    #[test]
    fn every_value_in_words() {
        let p = serde_json::json!({ "values": { "heart_rate_bpm": 72, "weight_kg": 71.35, "temperature_c": 21.0, "open": true, "moving": false, "mode": "eco", "co2_ppm": 640, "battery_pct": 80 } });
        let r = super::readings(&p);
        for part in ["21.0 °C", "heart rate 72 bpm", "weight 71.35 kg", "open", "mode eco", "co2 640 ppm", "battery 80%"] {
            assert!(r.contains(part), "{part} in {r}");
        }
        assert!(!r.contains("moving") && !r.contains("temperature"), "{r}");
    }

    #[test]
    fn aprs_weather_and_telemetry_in_words() {
        let w = serde_json::json!({ "weather": { "temp_c": 25.0, "humidity_pct": 50.0, "pressure_hpa": 990.0, "wind_dir_deg": 220.0, "wind_ms": 1.788, "gust_ms": 2.235, "rain_1h_mm": 0.0 } });
        assert_eq!(super::aprs_values(&w), "25.0 °C · 50 % · 990.0 hPa · wind 220° 1.8 m/s · gust 2.2 m/s · rain 0.0 mm/h");
        let t = serde_json::json!({ "telemetry": { "seq": "005", "analog": [1034.8, -32.0, null], "digital": "01101001", "names": ["Battery", "Btemp"], "units": ["v/100", "deg.F"], "on": ["Sun"], "title": "Balloon" } });
        assert_eq!(super::aprs_values(&t), "Balloon #005: Battery 1034.8 v/100 · Btemp -32 deg.F · on: Sun");
        let raw = serde_json::json!({ "telemetry": { "seq": "7", "analog": [199.0], "digital": "01101001" } });
        assert_eq!(super::aprs_values(&raw), "#7: 199 · bits 01101001");
        assert_eq!(super::aprs_values(&serde_json::json!({ "comment": "hi" })), "");
    }

    /// Channels and decoders take their facts from the service catalogue: every built-in channel is
    /// heard the way a service at its frequency says (its listen mode, with that width or one within
    /// its occupied range), and every decoder card is backed by a service.
    #[test]
    fn channels_and_decoders_agree_with_the_services() {
        let all = sdr_catalog::services();
        let mut bad = Vec::new();
        for p in sdr_ch_radio::presets::all() {
            let mode = format!("{:?}", p.mode);
            let span = [p.hz - p.bandwidth_hz / 2.0, p.hz + p.bandwidth_hz / 2.0];
            let fits = sdr_catalog::services_at(all, p.hz).iter().any(|s| {
                s.listen.mode == mode && (p.bandwidth_hz == s.listen.bandwidth_hz || (s.width_hz[0]..=s.width_hz[1]).contains(&p.bandwidth_hz))
                    // A band overview (TETRA's whole network) spans one of the service's ranges.
                    || s.ranges_hz.contains(&span)
            });
            if !fits {
                bad.push(format!("{} / {} at {} Hz: {mode} {} Hz", p.group, p.name, p.hz, p.bandwidth_hz));
            }
        }
        assert!(bad.is_empty(), "{} channels disagree with the services:\n{}", bad.len(), bad.join("\n"));
        for d in super::DECODERS {
            assert!(all.iter().any(|s| s.decode.iter().any(|x| x.id == d.id)), "no service has decoder {}", d.id);
        }
    }

    #[test]
    fn distances() {
        // Copenhagen – London ≈ 955 km; antipodes ≈ half the circumference.
        let d = super::distance_km((55.68, 12.57), (51.51, -0.13));
        assert!((d - 955.0).abs() < 10.0, "{d}");
        assert!((super::distance_km((0.0, 0.0), (0.0, 180.0)) - 20_015.0).abs() < 1.0);
    }

    #[test]
    fn acars_lines_follow_address_flight_and_registration() {
        let e = |line: &str, p: serde_json::Value| (0.0, line.to_string(), p);
        let log = [
            e(
                "a",
                serde_json::json!({"label": "H1", "icao": "45AC2D", "reg": "OY-RSD", "flight": "SK1234"}),
            ),
            e(
                "b",
                serde_json::json!({"label": "H1", "reg": "OY-RSD", "flight": "SK1234"}),
            ),
            e(
                "c",
                serde_json::json!({"label": "Q0", "reg": "D-ARSD", "flight": "SAS1234"}),
            ),
            e(
                "d",
                serde_json::json!({"label": "H1", "reg": "EI-RSD", "flight": "FR42KD"}),
            ),
            e("e", serde_json::json!({"address": 1, "text": "pager"})),
        ];
        assert_eq!(
            super::acars_for(log.iter(), "45AC2D", Some("SAS1234")),
            ["a", "b", "c"]
        );
        assert!(super::acars_for(log.iter(), "4CA7B5", Some("RYR42KD")).is_empty());
    }

    #[test]
    fn blocked_art_matches_only_the_same_picture() {
        let blocked = [super::art_hash(b"an advert")];
        assert_eq!(blocked[0].len(), 32);
        assert!(blocked.contains(&super::art_hash(b"an advert")));
        assert!(!blocked.contains(&super::art_hash(b"an album cover")));
    }

    #[test]
    fn base64_decodes() {
        assert_eq!(super::base64("TWFu").unwrap(), b"Man");
        assert_eq!(super::base64("TWE=").unwrap(), b"Ma");
        assert_eq!(super::base64("TQ==").unwrap(), b"M");
        assert!(super::base64("T@==").is_none());
    }

    #[test]
    fn picture_rows_land_in_place() {
        let mut p = super::Picture {
            mode: "Fax".into(),
            width: 2,
            rgb: Vec::new(),
            done: false,
            tex: Default::default(),
            dirty: false,
        };
        p.put_row(1, &[10, 20], true);
        assert_eq!(p.rgb, [0, 0, 0, 0, 0, 0, 10, 10, 10, 20, 20, 20]);
        p.put_row(0, &[1, 2, 3, 4, 5, 6], false);
        assert_eq!(&p.rgb[..6], &[1, 2, 3, 4, 5, 6]);
        // Wrong width is refused.
        p.put_row(2, &[1, 2, 3], false);
        assert_eq!(p.rgb.len(), 12);
    }

    #[test]
    fn video_event_becomes_an_image() {
        let p =
            serde_json::json!({"width": 2, "height": 1, "format": "gray8", "pixels_b64": "AP8="});
        let img = super::video_image(&p).unwrap();
        assert_eq!(img.resolution(), [2, 1]);
        assert_eq!(img.pixels()[1], eframe::egui::Color32::WHITE);
        // Wrong size is refused rather than drawn garbled.
        assert!(super::video_image(&serde_json::json!({"width": 3, "height": 1, "format": "gray8", "pixels_b64": "AP8="})).is_none());
    }

    /// Every card has its bands in config/decoder-bands.json; DECT's whole-band entry is the band centre.
    #[test]
    fn every_card_has_bands() {
        let empty: Vec<&str> = super::DECODERS.iter().filter(|d| d.bands().is_empty()).map(|d| d.id).collect();
        assert!(empty.is_empty(), "no bands for {empty:?}");
        assert_eq!(super::def("dect").unwrap().bands()[0].1, sdr_ch_dect::BAND_CENTRE);
    }

    /// Every built-in band gives the receiver a real mode and a bandwidth the decoder's sample rate
    /// carries, and every LoRa band shows its preset's bandwidth.
    #[test]
    fn bands_set_the_radio() {
        let (all, _) = sdr_catalog::load::<sdr_catalog::DecoderBands>(&sdr_catalog::Builtin, None, "decoder-bands");
        for e in &all {
            let d = super::def(&e.decoder).unwrap();
            for b in &e.bands {
                let at = format!("{}: {}", d.id, b.label);
                let mode = b.mode.as_ref().map(|m| serde_json::from_value::<super::Mode>(serde_json::json!(m)));
                assert!(mode.is_none_or(|m| m.is_ok()), "{at}: mode");
                let bw = b.bandwidth_hz.unwrap_or(d.bandwidth_hz);
                let rate = b.sample_rate_hz.unwrap_or(0.0).max(crate::plugins::min_rate(d.id));
                assert!(bw > 0.0 && bw <= rate, "{at}: bandwidth {bw} above the sample rate {rate}");
                assert!(b.settings.as_ref().is_none_or(serde_json::Value::is_object), "{at}: settings");
                if d.id == "lora" {
                    let p = sdr_ch_lora::PRESETS.iter().find(|p| p.0 == b.preset).expect("a LoRa preset");
                    assert_eq!(bw, p.2, "{at}");
                }
            }
        }
    }

    /// Every band of every decoder card has a demo-radio signal reaching within ±0.8 MHz of it, so the
    /// demo works wherever a card is started. Bands added later need one too.
    #[test]
    fn demo_has_a_signal_on_every_band() {
        // (card, band): no signal of the right kind can be made on the demo radio.
        const NONE: &[(&str, &str)] = &[
            // No LRPT synthesiser outside the wxsat tests (137.100 MHz has the APT picture).
            ("wxsat", "Meteor-M N2-3 · 137.900 MHz (LRPT)"),
            ("wxsat", "Meteor-M N2-4 · 137.100 MHz (LRPT)"),
            ("wxsat", "Meteor-M 80k · 137.900 MHz (LRPT)"),
            ("wxsat", "MetOp-B/C · 1701.3 MHz (AHRPT)"),
            ("wxsat", "NOAA-19 · 1698.0 MHz (HRPT, recordings)"),
            ("wxsat", "NOAA-15 · 1702.5 MHz (HRPT, recordings)"),
            ("wxsat", "NOAA-18 · 1707.0 MHz (HRPT, recordings)"),
            ("wxsat", "GOES-East/West · 1694.1 MHz (HRIT)"),
            // Its centre is 4 MHz from both channels (each channel has one).
            ("zwave", "North America · all channels"),
            // The demo fills Band III with DAB: blocks 8A–8D sit on VHF channel 8.
            ("dvbt", "VHF ch 8 · 198.5 MHz"),
            // The demo radio stops at 6 GHz: the beacon is on its LNB band, 741.5 MHz.
            // A launch is too wide for the demo radio (3.57 Mbit/s at 8 MS/s).
            ("falcon9", "2232.5 MHz · second stage"),
            ("datv", "QO-100 beacon · 10491.5 MHz"),
            ("datv", "QO-100 wideband · 10497 MHz"),
            // No terrestrial DATV transmitter on the demo radio (70 cm has cubesats, 23 cm analog TV).
            ("datv", "DATV 70 cm · 437 MHz"),
            ("datv", "DATV 23 cm · 1255 MHz"),
            // 160 kHz from the A blocks, where the demo's ensembles are; a real one uses either.
            ("dab", "10N · 210.096 MHz"),
            ("dab", "11N · 217.088 MHz"),
            ("dab", "12N · 224.096 MHz"),
            // The demo's ORION Endpoint meter stays on the lowest channel, 904.56 MHz.
            ("badger_orion", "914.56 MHz · middle channel"),
            ("badger_orion", "924.56 MHz · highest channel"),
            // The demo's end-of-train device is on 457.9375 MHz.
            ("tones", "End-of-train (New Zealand) · 450.2625 MHz"),
        ];
        let signals = sdr_dev_demo::signals();
        let missing: Vec<String> = super::DECODERS
            .iter()
            .flat_map(|d| d.bands().iter().map(move |b| (d.id, b.0, b.1)))
            .filter(|(id, label, _)| !NONE.contains(&(*id, *label)))
            // The demo's DJI drone flies on the two first-try channels, 2414.5 and 5741.5 MHz.
            .filter(|(id, label, _)| *id != "droneid" || ["2414.5 MHz", "5741.5 MHz"].contains(label))
            .filter(|(_, _, hz)| !signals.iter().any(|(s, half)| (s - hz).abs() <= 0.8e6 + half))
            .map(|(id, label, _)| format!("{id}: {label}"))
            .collect();
        assert!(missing.is_empty(), "no demo signal for {missing:#?}");
    }
}
