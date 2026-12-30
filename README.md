# RustSDR

A software-defined radio (SDR) app written in Rust: listen, look at the spectrum, and decode what is on air.
It runs on macOS, Windows, Linux and in the browser, with RTL-SDR, HackRF, Airspy (R2, Mini, HF+) and Mini SDR (MSi2500) radios,
and more radios through SoapySDR. It is open source (AGPL-3.0) and receive-first: it transmits only to learn, from a HackRF into a
cable or within the licence-free and amateur bands, and JS8/FT8 and an armed packet BBS
gateway through your own licensed transceiver ([TRANSMISSION.md](TRANSMISSION.md)).

**[▶ Try it in your browser](https://rustsdr.github.io/rustsdr/)** · **[Download](https://github.com/RustSDR/rustsdr/releases)** · **[Guide](docs/guide.md)** · [Open work](TODO.md) · [Design notes](KNOWLEDGE.md)

The browser version has a demo radio with signals for every decoder except FreeDV RADE. USB radios work there too,
over WebUSB in Chrome or Edge.

## What it does

| | |
|---|---|
| **Listen** | WFM with stereo and RDS, NFM, AM, SSB, CW · several receivers per radio · recording · speech-to-text transcripts |
| **Decode** | Digital voice (DMR, P25, NXDN, D-Star, YSF, M17) with trunk following · aircraft (ADS-B, ACARS, VDL2, HFDL, Inmarsat aero) · VOR and ILS navaids · ships (AIS) · pagers · APRS · DAB+ and DRM radio · weather satellites · radiosondes · 406 MHz distress beacons · GPS/Galileo position · TETRA · DECT · GSM cell info · Inmarsat-C · LoRa/Meshtastic and LoRa APRS · ISM sensors · JS8, FT8 and WSPR |
| **Watch** | 🛡 Survey › 📶 Band monitor: live or swept bands, signal log, rings view, overnight watch · 🔎 Room: find unknown transmitters in a room, compare with a saved normal, what your computer gives off (load test waterfall, screen and keyboard labs on your own equipment) · drone links, Remote ID and DJI DroneID (opt-in) |
| **Position** | 🎯 Where your receiver is without GPS: VOR bearings, DAB network delays, cell timing calibrated at a known place, signal strengths and nearby Wi-Fi (your own access point list, or BeaconDB only when you press its button), where a recording was made from the Doppler curves of passing propeller aircraft and helicopters (Workbench › Aircraft Doppler), and the Doppler curves of satellite passes (`rustsdr satfix`), each with its error ellipse on the map and combined; stays on your computer unless you switch on *Share my estimated position* (MQTT and MCP only) |
| **Measure** | 📉 Antenna analyser with a NanoVNA or your own SDR plus a noise source and bridge: SWR, impedance, Smith chart, cable length and faults, calibration, Touchstone files ([docs/vna.md](docs/vna.md)) · 📐 antenna calculator |
| **Experiment** | 🔀 Flowgraph: wire filters, demodulators, bit and packet blocks and probes on a canvas, GNU Radio style, and run the graph on a receiver |
| **Identify** | The Identify tab: measure a signal and match it against the Signal Identification Wiki database, and the AI when nothing matches · official licence registers · harmonics and spurs grouped under their source · 🔬 Workbench › Analyse: every emission in a recording found, its modulation named with the evidence and a confidence, symbol rate, bits and the decoders that fit (`rustsdr analyse`) |
| **Transmit** | 📶 Transmit: test signals, voice from WAV files and amateur digital modes from a HackRF, for learning, through one gate (conducted, licence-free SRD, or amateur with your callsign); protected bands refused in every mode; a dry run writes the IQ to a file ([TRANSMISSION.md](TRANSMISSION.md)) |
| **Space** | 🌍 Satellite passes, Doppler tracking, alarms · weather pictures · space weather |
| **Anywhere** | `rustsdr serve`: a web receiver for other devices · `rustsdr-node`: radios on a Raspberry Pi · a command line for scripts · AI assistants through MCP · decoded sensors in Home Assistant over MQTT |

Every feature is described in the **[guide](docs/guide.md)**.

## Install

- **macOS** (`aarch64` = Apple silicon, `x86_64` = Intel): unzip, then run `xattr -dr com.apple.quarantine` on the unzipped
  folder, or open RustSDR.app once and click *Open Anyway* in System Settings › Privacy & Security (the build is not signed).
- **Windows:** unzip and run RustSDR.exe; at the SmartScreen warning choose *More info › Run anyway*. USB radios need the
  WinUSB driver: install it with [Zadig](https://zadig.akeo.ie/) (see [WebUSB](docs/guide.md#the-browser-build-and-webusb)).
- **Linux** (`x86_64`, `aarch64`): `sudo apt install ./RustSDR-*-linux-<arch>.deb` (menu entry and udev rule included;
  replug the radio). Or untar, run `./rustsdr-gui`, and let your user open the radios without root with the udev rule from this repository:
  `sudo install -m 0644 scripts/pi/99-rustsdr.rules /etc/udev/rules.d/ && sudo udevadm control --reload-rules && sudo udevadm trigger`.
  The DVB kernel driver must not hold an RTL-SDR (`rmmod dvb_usb_rtl28xxu` or blacklist it).
- **Raspberry Pi:** see [docs/raspberry-pi.md](docs/raspberry-pi.md).
- **Docker** (the `rustsdr` command line and web receiver): `docker build -t rustsdr .`, then
  `docker run --rm --device /dev/bus/usb -p 8073:8073 rustsdr serve --device rtlsdr --listen 0.0.0.0:8073`
  and open the link it prints. Without `--device` and arguments it runs the demo radio.

On the first start the app shows a short notice: receiving some signals may be forbidden or need a licence where you
are.

## Quick start

1. Start RustSDR and pick a radio, or what you want to do under **I want to…** (with no radio plugged in, those open the demo radio; **Learn with the demo** does so directly).
2. Click a signal on the spectrum or waterfall to tune to it. Pick the mode (WFM, NFM, AM…) in the top bar.
3. Open **🔍 Decode** to start a decoder, or **🛡 Survey** to watch a band or sweep a room.
4. Radio not found? *Radio not listed or not working? Diagnose…* on the start page writes a report you can send.

From the command line:

```sh
rustsdr devices                               # radios and sound outputs
rustsdr listen -d rtlsdr -f 100.8M -m wfm     # play a station
rustsdr serve -d rtlsdr -f 100M               # web receiver on http://127.0.0.1:8073
```

More commands are in the [guide](docs/guide.md#command-line).

## Build from source

Needs Rust (the version is pinned in `rust-toolchain.toml`). On Linux also install
`libasound2-dev libdbus-1-dev libpcap-dev pkg-config cmake clang libclang-dev`. On Windows the speech-to-text
build needs LLVM's libclang (set `LIBCLANG_PATH` if it is not found).

```sh
cargo run --release -p sdr-app                     # desktop app (add `-- demo` for the demo radio)
cargo install --path crates/sdr-server             # the `rustsdr` command line
(cd crates/sdr-app && trunk serve --release)       # browser build (cargo install trunk)
cargo test --workspace --exclude sdr-app
cargo test -p sdr-app -- --test-threads=2           # the app's UI tests, two at a time to stay real-time
cargo test --release -p sdr-app -- --ignored --nocapture   # real-time budget check
RUSTSDR_SOAK_MINUTES=480 cargo test --release -p sdr-app --test soak -- --ignored --nocapture   # overnight soak: memory and CPU per minute to a CSV
scripts/macos-app.sh                               # macOS app bundle in target/release/RustSDR.app
```

**Releases:** changes reach `main` through pull requests, and every merge that passes CI is released for macOS, Windows, Linux and the
browser at one new version: the next patch after the newest `v<major>.<minor>.*` tag (`v0.1.0`, `v0.1.1`, ...),
with major and minor taken from `version` in the root `Cargo.toml`. To start a new major or minor version,
change it there. The app checks for newer
releases (Settings › Window › Updates).

### Project layout

The code follows clean architecture: dependencies point inward, from the app to the domain.

| Crate | Layer |
|---|---|
| `sdr-core` | Domain: types, ports (`Device`…), `Command`/`Event` protocol |
| `sdr-dsp` | Leaf DSP library |
| `sdr-plugin-api` | Plugin contract (`DevicePlugin`, `RxChannelPlugin`, `Registry`, `test_rx_channel`) |
| `sdr-session` | Use cases: plugin host, DSP pipeline (shift → decimate → channel), spectrum |
| `sdr-vocoder` | Speech decoders for digital voice: AMBE+2 3600x2450, D-Star AMBE 3600x2400, IMBE 7200x4400, Codec 2 3200/1600 (M17) |
| `sdr-position` | The receiver's own position from known transmitters: bearings, TDOA, calibrated cell timing, signal strength and their fusion, with error ellipses (no I/O) |
| `sdr-flyover` | Acoustic Doppler: where a recording was made, from aircraft and helicopter flyover tones matched against aircraft tracks (no I/O but file and download helpers) |
| `sdr-sat` | Satellites from TLEs: SGP4 position/track, look angles, pass prediction, Doppler, footprint (no I/O) |
| `sdr-catalog` | Presets as JSON: the built-in `config/*.json` documents merged with the user's own files by key |
| `sdr-txmodes` | Transmit signals from text for the HackRF: voice from WAV files (AM, NFM, WFM, SSB) and the amateur digital modes built with the encoders in the tree |
| `sdr-radar` | Passive bistatic radar: clutter cancellation, cross-ambiguity map, CFAR, tracker, ADS-B truth (`rustsdr radar`; no I/O beyond readers and writers) |
| `sdr-remoteid` | Drone Remote ID messages and their Bluetooth and Wi-Fi framings |
| `sdr-diagnose` | Report on USB radios RustSDR cannot use yet, for writing a driver (`rustsdr diagnose`, the app's Diagnose window) |
| `crates/ft8`, `crates/js8`, `crates/wspr` | FT8/FT4, JS8 and WSPR modems and message packing |
| `sdr-rigctl` | gqrx-compatible rigctl server (lines over 1 KiB and HTTP requests are dropped) |
| `plugins/devices/file` | IQ file playback: WAV, SigMF, raw cu8/cs8/cs16/cs32/cf32/cf64 and real-only samples; seek; reads SDR++/gqrx file names |
| `plugins/devices/rawiq` | Raw IQ as a radio: over TCP (connect) or UDP (listen) in cu8/cs8/cs16/cf32, a sound card (left = I, right = Q), or a loopback from a receiver in this program; IQ out over UDP |
| `plugins/devices/remote` | Receivers shared by other programs: KiwiSDR (WebSocket IQ) and SDR++ Server clients |
| `plugins/devices/atsmini` | ATS-Mini pocket receiver (ESP32-S3 + SI4732): its headphone audio from a sound card made into IQ around its dial (USB above, LSB below), its dial, band, mode and signal over the USB serial remote, tuning by its own keys; a simulated one for the demo |
| `plugins/devices/demo` | Demo radio: tunes 100 kHz–6 GHz and generates FM, airband, Morse (three stations on 40 m for the CW skimmer), RTTY (two stations on 20 m), PSK31/63, QPSK31 and PSK125R, the TDF time signal (162 kHz), NAVTEX, DSC, JS8, FT8, WSPR, APRS, cubesat packets (145.900 and 436.500 MHz), pagers (POCSAG/FLEX/GSC), DTMF/selcall, an end-of-train device (457.9375 MHz), an aviation SELCAL call (8891 kHz), DMR, dPMR, P25, trunked DMR/Capacity Plus/P25 sites, YSF, D-Star, M17, ISM, ADS-B, UAT (978 MHz), ACARS/VDL2, HFDL (8942, 8977 and 11184 kHz), AIS, LoRa, APT, amateur-TV (1255 MHz test card), drone links (FPV video on 5658 MHz, OFDM on 5.8 GHz, FHSS at 2.44 GHz, LoRa control at 867.5 MHz), SSTV, weather fax, a DAB ensemble (block 5A), a DRM shortwave station (3965 kHz), the QO-100 DVB-S2 beacon as a 9750 MHz LNB gives it (741.5 MHz), an Inmarsat STD-C EGC broadcast (1537.70 MHz), an Inmarsat aero P-channel (1545.035 MHz), radiosondes, a 406 MHz distress beacon and a second-generation beacon (406.05 MHz), a VOR beacon and an ILS localizer, a TETRA cell, DECT bases, GNSS satellites and a GSM cell in real time, and a noise bridge for the antenna analyser |
| `plugins/channels/radio` | WFM (stereo, RDS, 67/92 kHz SCA subcarrier with MPX view), NFM, AM, DSB, USB, LSB, CW demodulator |
| `plugins/channels/fsk` | RTTY (auto baud/shift/polarity), NAVTEX (SITOR-B FEC), DSC (VHF channel 70 and MF/HF) |
| `plugins/channels/psk` | PSK31 to PSK500, QPSK31/63 and PSK125R/250R/500R: every signal in the passband at once, speed and mode found per signal |
| `plugins/channels/timesig` | Radio time signals DCF77, MSF, TDF and WWVB read to a date and time |
| `plugins/channels/cubesat` | Amateur satellite packets: AX.25 at 1200 Bd AFSK and 4800/9600 Bd G3RUH, GOMspace AX100 frames |
| `plugins/channels/analyser` | Signal analysis: finds every emission in a recording, its modulation, symbol rate and bits (`rustsdr analyse`, Workbench › Analyse) |
| `plugins/channels/satdoppler` | A satellite's downlink carrier measured once a second for Satellite Doppler positioning |
| `plugins/channels/flow` | Flowgraph: a graph of DSP blocks, kept as the channel's settings, run on a receiver's IQ |
| `adapters/audio` | Sound output (cpal; WebAudio in the browser) |
| `adapters/rig` | Transceiver link for JS8/FT8 and packet transmit: rigctld (or one it starts with the rig's serial settings and DTR/RTS PTT), a PTT command or VOX, split, a PTT test, through the transmit lock, with the packet keying limits |
| `crates/ax25` | AX.25 2.2: frames, the connected-mode link (timers, retries, window), KISS framing (no I/O) |
| `adapters/packet` | Packet station: the radio BBS gateway to a telnet BBS, a KISS TNC on TCP, sound-card receive (native only) |
| `adapters/vna` | Antenna analyser: the NanoVNA's USB serial shell (serialport; WebSerial in the browser), a simulated analyser, SWR/impedance/TDR/SOL maths and Touchstone, and the maths for the radio itself with a noise source and bridge |
| `adapters/radioid` | RadioID.net amateur lists: download on request (conditional GET), ID index, repeaters (native only) |
| `adapters/beacondb` | Wi-Fi and Bluetooth position: BeaconDB's geolocate lookup only on request (filtered, no names sent) and the user's own access point list solved locally (native only) |
| `adapters/galileo` | Galileo E1-B spreading codes: taken on request from the EU's Galileo interface document, never shipped (native only) |
| `sdr-app` | egui desktop + browser UI: spectrum, waterfall, channels |
| `sdr-mcp` | MCP server: the tools, stdio/HTTP transports, assistant setup (`rustsdr mcp`, Settings › Assistants) |
| `sdr-server` | The `rustsdr` command line and the web receiver (`rustsdr serve`) |
| `sdr-node` | `rustsdr-node`: radios and decoders on a Raspberry Pi |

Decoders live in `plugins/channels/`, radio drivers in `plugins/devices/`, and links to the outside world (sound,
USB, AI, downloads) in `adapters/`. The specs the decoders are built from are in `docs/specs/`.

## Credits and licensing

RustSDR stands on the shoulders of these projects. Their feature sets, manuals and published protocols define what RustSDR aims to do. Thank you to their authors and communities:

| Project | Original author(s) | License | Used for |
|---|---|---|---|
| [SDR++](https://github.com/AlexandreRouma/SDRPlusPlus) | Alexandre Rouma (Ryzerth) and contributors | GPL-3.0 | Feature reference (receiver, VFOs, modules) |
| [SDRangel](https://github.com/f4exb/sdrangel) | Edouard Griffiths (F4EXB) and contributors | GPL-3.0 | Feature reference (channel plugins, features, REST API) |
| [gqrx](https://github.com/gqrx-sdr/gqrx) | Alexandru Csete (OZ9AEC); maintained by the gqrx-sdr team | GPL-3.0 | Feature reference (receiver, remote control) |
| [JS8Call](https://github.com/js8call/js8call) | Jordan Sherer (KN4CRD) and contributors | GPL-3.0 | Feature and protocol reference (JS8 messaging) |
| [WSJT-X](https://wsjt.sourceforge.io/) / FT8 | Joe Taylor (K1JT), Steve Franke (K9AN) and the WSJT team | GPL-3.0 | JS8 is derived from FT8; the published FT8 protocol papers and the WSPR protocol description are a reference |
| [rtl-sdr / librtlsdr](https://github.com/osmocom/rtl-sdr) | Steve Markgraf, osmocom and contributors | GPL-2.0-or-later | Hardware behaviour, documented as a clean-room spec (docs/specs/); the E4000 and FC0012 tuner drivers are ported from it |
| [HackRF / libhackrf](https://github.com/greatscottgadgets/hackrf) | Michael Ossmann, Great Scott Gadgets and contributors | libhackrf: BSD-3-Clause (tools: GPL-2.0) | USB protocol reference for the HackRF driver |
| [libairspy](https://github.com/airspy/airspyone_host) and [libairspyhf](https://github.com/airspy/airspyhf) | Youssef Touil, Benjamin Vernoux, Ian Gilmour, Michael Ossmann, Jared Boone | BSD-3-Clause (libairspy's IQ converter: Airspy-only licence, not used) | USB protocol of the Airspy and Airspy HF+ drivers |

[docs/open-source-survey.md](docs/open-source-survey.md) compares every RustSDR decoder with the open-source decoders for the same signals and lists what to port next.

All names are trademarks of their respective owners. RustSDR is not affiliated with or endorsed by any of these projects.

**How the licenses fit together**
- **RustSDR's license:** RustSDR is free software under the **GNU Affero General Public License v3.0** (`AGPL-3.0-only`, see [LICENSE](LICENSE)). It is compatible with the GPL-3.0 projects above (GPLv3 section 13 allows combining GPLv3 and AGPLv3 work), with GPL-2.0-or-later code such as librtlsdr (via "or later"), and with BSD/MIT/Apache code.
- **Network use:** if you run a modified RustSDR as a service others use over a network (for example `rustsdr serve`), the AGPL requires you to offer those users the corresponding source code. The web receiver links to the source for this reason; point that link at your modified version.
- **Code from other projects:** code under a license compatible with AGPL-3.0-only (GPL-3.0, GPL-2.0-or-later, AGPL-3.0, LGPL-3.0, MPL-2.0, Apache-2.0, MIT, BSD, …) may be read and reused. Everything copied, ported or translated into this repository is listed in [THIRD_PARTY.md](THIRD_PARTY.md) with its license, and keeps its copyright notice in the file. GPL-2.0-only and unlicensed code are not used, LGPL-2.1-only code is not copied, and designs follow textbook methods. Every external source is logged in [KNOWLEDGE.md § Provenance](KNOWLEDGE.md#provenance). Much of RustSDR was written clean-room from specs in plain language (`docs/specs/`); those specs stay.
- **BSD-3-Clause:** the HackRF and Airspy drivers keep libhackrf's, libairspy's and libairspyhf's BSD-3-Clause copyright notices in their source, as that license requires.
- **Dependencies:** CI runs `cargo deny check licenses` ([deny.toml](deny.toml)) and fails if a dependency's license is not compatible with AGPL-3.0. Hamlib (LGPL) is used over the network via `rigctld`.
- **Included third-party code and data:** FAAD2 (GPL-2.0-or-later) and libxaac (Apache-2.0) for AAC audio, the JS8Call tables (GPL-3.0), parts ported from GPL, AGPL, MIT and BSD decoders and drivers (for example Aircraft Doppler from dopplertrack, MIT) and test vectors; see [THIRD_PARTY.md](THIRD_PARTY.md). Third-party databases, registers and recordings are downloaded only when you ask, never bundled.
- **Galileo spreading codes:** the Galileo E1-B codes are © European Union and published in the Galileo OS SIS ICD under terms that allow using and copying them but not passing that right on. They are therefore not part of RustSDR; the app downloads the ICD from the European GNSS Service Centre only when you ask, and that copy stays under the ICD's terms.
- **Contributions:** they are accepted under the same license (AGPL-3.0).
