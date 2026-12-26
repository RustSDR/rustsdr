# TODO

What is missing or still required, by theme. Design decisions and history are in KNOWLEDGE.md (§ Design decisions and history); what other apps have is in § Parity with other apps. A source app in brackets, e.g. (SDR++, gqrx), means that app has the feature. Delete an item when it is merged; git history keeps it.

Legend: 📡 needs hardware · ⏸ later, by choice

Done so far: the receiver, the decoders, sweeps and the Monitor, MCP, the web receiver and the browser build are built and tested on the demo radio; docs/guide.md describes what works.

What blocks the rest:
- **Hardware or real recordings** (§ 1, and the "on a real recording" and "no frame facts" lines in § 2 and § 8): radios, antennas, a dish, real networks, and captures of the ISM devices whose frames are not published. Most DMR, TETRA and GNSS `shortcut:` comments wait on real captures too.
- **Licence or missing specs:** SpyServer (no public protocol), DVB-T2 (ETSI EN 302 755 to read first), Parquet (only the large Arrow crate writes it), MUF/E-skip (no documented feed), code signing (paid Apple and Windows certificates).
- **A decision from the owner:** § 9.
- **Everything else** is software that can be built without a radio.

## 1. Hardware checks 📡

### Hardware tests (`#[ignore]`)
Run with the radio plugged in: `cargo test --release -p <crate> -- --ignored --nocapture`.
- [ ] Airspy R2 or Mini: `sdr-dev-airspy` `live_airspy_streams` (packed 12-bit samples, the real-to-IQ conversion, the spectrum the right way round).
- [ ] Airspy HF+ (Dual port or Discovery): `sdr-dev-airspyhf` `live_airspyhf_streams` (the fine shift puts a known station on its frequency).
- [ ] NanoVNA-X: its binary `scan_bin` sweep on a real NanoVNA-X (the -H4 with stock firmware 1.2.52 passes the live test, the analyser, Analyse antenna, a pulled cable and WebSerial in Chrome).

### Untested on real hardware
- [ ] 📉 Antenna analyser › Use the radio with a real noise source and return-loss bridge, on an RTL-SDR and the Mini SDR: the OPEN-to-LOAD margin, whether the trimmed step edges (25 %) clear the tuner's filter, an antenna's SWR against a NanoVNA's; the vector mode on a KrakenSDR.
- [ ] RTL-SDR bias tee switched off at open and on close.
- [ ] DAB on a weak single-frequency block (sync but no FIC): a receiver once spun for ever there, re-aligning between two timing peaks; the fix (one large re-alignment per frame, the offset reset when lock is lost) is checked on generated echoes only, as a 60 s recording of the same block did not trigger it.
- [ ] ATS-Mini on the real radio (firmware 2.11 and 2.34+): the status log switched on and back off, the view following the knob, tuning by encoder steps (E/e or R/r by layout) and by `F`, the mode keys, the band and the receiver's mode on every tune (the broadcast bands from 11M to 90M on newer firmware too), the receiver following a mode turned on the radio, the sound card's IQ the right way round in USB and LSB, no reset on open or close; a band scan, the FM station list and the Band monitor (how long each tune takes, what its meter reads); and a browser version (no sound-card IQ there yet).
- [ ] RTL-SDR `direct_sampling` 0 refused when the tuner is unknown.
- [ ] Z-Wave's second channel follows the receiver.
- [ ] Spur rules in `crates/sdr-session/src/relate.rs` (comb, tuning step, 625 kHz grid): tuned on RTL-SDR and HackRF sweeps only; check them on an Airspy, an SDRplay and the Mini SDR.
- [ ] Unexplained pairs in a room sweep, 2.16 MHz apart: 41.906/44.066 MHz and 51.569/53.725 MHz.
- [ ] RTL-SDR spec open questions on the dongle: PLL lock, register 0x05 bit 7.
- [ ] RTL-SDR Blog V4.
- [ ] The 📶 Monitor on the TETRA uplink (swept on an RTL-SDR, live on a Mini SDR).
- [ ] One-radio echo test on a strong FM station; passive radar with GSM on a real mast.
- [ ] Room sweep + Save/Compare with a 433 MHz remote; typed digits and the mode menu.
- [ ] TEMPEST: Sweep › This computer on real hardware: the load test and its span sweep, the screen lab on a real monitor with a HackRF, the keyboard lab on a real USB keyboard.
- [ ] Browser build with WebUSB in Chrome on real radios; the web receiver on a real phone. The RTL-SDR passes in Chrome (sound, waterfall, RDS).
- [ ] Mini SDR (MSi2500) in the browser: it connects (the chooser lists it as "RSP1"), but only about half the samples arrive at 2 MS/s with 14-bit samples, and it still failed with 8-bit ones. After an earlier session it may send nothing until unplugged; the page now resets it over USB first. Next: count the USB reads that come back per second against the expected rate, try 32 reads in flight (as the desktop), and check whether the page's 5 ms read loop or the WebUSB transfers are the bottleneck. The desktop driver is fine. Lead: OpenRSP's packet unpacking and stream transport (`src/core/dsp/Packet.cpp`, `src/service/stream/StreamTransport.cpp`, GPL-3.0-or-later) and its firmware's endpoint-underrun counters. Second lead: libmirisdr-6's firmware markers for lost samples and its half-data real modes (§ 4).
- [ ] Airspy and Airspy HF+ over WebUSB in Chrome; the Airspy gain steps in dB; the HF+ calibration from flash and its AGC.
- [ ] Follow the rig's dial with a real rig through rigctld.
- [ ] Packet BBS on air: a real rig (rigctld and VOX), a real OxideBBS, and callers using another TNC (a hardware TNC or other KISS software) at 1200 baud.
- [ ] Packet BBS dry run on Windows: on Windows CI the dry-run WAV reads back with no frame although the burst was sent, so `dry_run_writes_the_answer_and_checks_the_licence` is skipped there; run it on a Windows machine and fix the cause.
- [ ] A hardware smoke test per release, per OS and in Chrome: HackRF and RTL-SDR play FM broadcast (both pass from the command line on macOS, the HackRF with RDS and with no short reads at 2–20 MS/s); the waterfall in the app keeps up at 20 MS/s (HackRF) and 2.4 MS/s on the web.

### Decoders on air
- [ ] 🎯 Position on air (checked on generated signals and hand-built events only): two or three real VORs (bearings against a known spot), DAB TII delays in a real single-frequency network (do the sites' static delays need listing?), and cells: calibrate at home with the cell scan, move a few km, compare. The receiver's clock drift between cells timed seconds apart is taken out with the median carrier ppm (checked on generated timings); check how well that holds over a band scan of a minute. Wi-Fi and Bluetooth (BeaconDB): checked with a stubbed transport only; try the Linux scan through `nmcli` and Bluetooth beacons on Linux and Windows on real hardware.
- [ ] M17 voice against a real capture (levels, frame order).
- [ ] P25 Phase 2 on a real system; NXDN control channel on a real site.
- [ ] A trunked DMR/P25/NXDN system: call following and LRRP; Cap+/Con+/XPT and LRRP token layouts are `shortcut: [U]`.
- [ ] Real off-air digital voice: DMR, dPMR, NXDN, P25, YSF, D-Star and M17.
- [ ] DAB on a real station: the ensemble, its service list, DAB+ audio (sound in 96 % of 150 s), the dynamic label text with its tags and the MOT slideshow (whole 320×240 JPEGs) decode on air at about 11–12 dB SNR. Still open: the programme guide (SPI/EPG), as no ensemble received announces it; at about 4 dB almost every DAB+ access unit still fails its CRC: weighing each carrier's soft bits by its own noise (now done; it also tunes out an interferer on part of the block) lifted good FIC blocks from 17 to 22 % and 78 to 83 % on two weak HackRF recordings, but sound only from 3 to 6 tenths in 30 s, so a weak block needs a better antenna, not more decoding; the DVB-T programme list on a real DVB-T multiplex (Denmark sends only DVB-T2, which the finder recognises).
- [ ] DVB-T finder on a weak multiplex (about 0 dB SNR and below): the mode flips between 4k, 8k, 16k and 32k from pass to pass, and twice it called a DVB-T2 multiplex DVB-T (8k, 1/16). Report only what most passes agree on. On air at 0 dB and above every pass agreed (two DVB-T2 multiplexes, 50 and 80 passes); at about −6 dB a HackRF saw 32k, 8k and 4k on one.
- [ ] ACARS, VDL2, AIS and APRS on air: the indoor test antennas (an RTL-SDR's and a HackRF's) heard no bursts at 131–162 MHz (VDL2 3 minutes at 136.975 MHz, ACARS 2–3 at 131.725 MHz, AIS and APRS 3–4 each); with a longer antenna on the HackRF, VDL2 8 minutes, ACARS 5 at 131.725 and 3 at 131.825 MHz and AIS 5 decoded nothing either, while an activity log of 130–139 MHz showed short bursts (0.5–1.2 s) at 131.82, 132.27, 134.56 and 135.22 MHz whose kind was not settled.
- [ ] FC2580 sticks have no gain control and clip 2–6 % of samples near strong stations; try the RTL2832's own IF AGC.
- [ ] ISM: a 433 MHz burst decoded as `alecto_v3` with 0.0 °C and 0 % (pulses 400 µs, gaps 2000/4000 µs, sync 7850 µs): probably another sensor.
- [ ] STD-C: one real capture end to end (an indoor HackRF heard nothing at 1537.7 and 1541.45 MHz), ideally with a circle or rectangle area broadcast (the area packing and the rectangle extent unit are unverified).
- [ ] TPMS on a real car: FSK polarity per radio, the Kia check, SMD3MA4/NIS315G3 pressure scale, 315 MHz tuning.
- [ ] GNSS (GPS, Galileo, GLONASS) with an active L-band antenna (30 s on a HackRF indoors with its amplifier and a whip found no satellite); DRM on an HF path.
- [ ] GPS, Galileo, GLONASS: confirm the navigation-message decoders on a real capture (first fix, week, time); for Galileo, after *Download the Galileo codes* in the GPS tab.
- [ ] Remote ID with a real drone or a test app; the Wi-Fi beacon vendor type 0x0D needs F3411 or a real capture. opendroneid-core-c (Apache-2.0, `libopendroneid/wifi.c`) builds the element as CID FA-0B-BC with type 0x0D, and its beacon frames can become tests.
- [ ] 868 MHz devices near the test site that no decoder names, measured from a HackRF recording of 866–870 MHz (local only): (a) 2-FSK at 19.2 kbit/s, about ±35 kHz, on 868.1 and 868.5 MHz: an 80-bit 1010… preamble, then 474F and a first byte BA (13.8 ms frames) or D2 (11.3 ms, sent 16 ms after a BA frame on the same channel, starting with the same bytes), and after those a 6.1 ms D2 frame at about 38 kbit/s, ±44 kHz, on 868.3 MHz; (b) 2-FSK at 40 kbit/s, ±24 kHz, on 869.06 MHz, 8 or 11.3 ms: a 0101… preamble, then A723A723, Elero's sync word, but Elero (in `ism`) sends 13 µs bits on 868.3 MHz and its length byte (after PN9) does not fit these frames; (c) short 40 kbit/s bursts (4.5 and 6.9 ms) on 868.1 MHz. No public layout matches any of them: name them first (a device on the bench, a label or a data sheet). Settled: 868.95 MHz is wM-Bus C1 (heat and water meters, decoded) and 868.42 MHz is Z-Wave 9.6 kbit/s (decoded). The Danfoss floor heating is most likely that Z-Wave traffic (two networks whose commands are all in class 0xF0, shown as Non-Interoperable): the Danfoss Link data sheet gives 868.42 MHz, and owners report it is Z-Wave with Danfoss's own commands; their layout is not published, so they stay bytes.
- [ ] No VOR or ILS was heard on air by an indoor HackRF (seven frequencies from 109.65 to 117.76 MHz).
- [ ] HFDL: on the sigidwiki recording dumphfdl's 37 "frames" are PDUs (36 at its native 20.25 kHz); we read 38 there and 39 resampled to 24 kHz, all of dumphfdl's except TAM383's report at 20.25 kHz, where one LPDU fails its check; Inmarsat aero on a real 1545 MHz signal (the band list is unverified; an indoor HackRF heard nothing at 1545.035 and 1545.06 MHz).
- [ ] PSK31/63/125 on a real HF signal (the test samples look synthetic).
- [ ] MPT1327 on a real site: auto mode can take other FFSK for MPT1327, and trunk following can tune to an analog voice channel.
- [ ] Burst decoders (BLE, LoRa, DECT) with a slow hardware AGC: do bursts get lost? (ADS-B lost all of them on an R820T's own AGC and now starts at the top gain; ISM, Z-Wave and wM-Bus decode on it.)
- [ ] The mesh frequencies in Decryption keys › How to add a key (Meshtastic 869.525/433.875/906.875 MHz, MeshCore 869.618/910.525 MHz) on a real mesh (nothing heard at 869.525 MHz in 3 minutes).

### Needs hardware we don't have
- [ ] HackRF One: FPV video on a real transmitter; DECT (1880–1900 MHz; no base station was in reach of the test); Zigbee (nothing heard on channels 11, 15, 20, 25 and 26) and nRF24 on a known device; Remote ID over Bluetooth coded PHY; DJI DroneID on a real drone (checked only on DroneSecurity's recordings); DATV on QO-100 (the DVB-S/S2 receiver, needs an LNB and a 13–18 V bias-T).
- [ ] KrakenSDR or two clock-shared RTL-SDRs: direction finding (Bartlett, MUSIC, bearings on the map); real coherence; which tuner switches the noise source; passive radar on real aircraft against ADS-B; sync accuracy, resync interval and USB hub limits (`rustsdr test --coherent`); resync after USB overflows; interferometer and beam steering, MIMO device sets (SDRangel); pseudo-Doppler DF with a switched antenna board; a tool to write dongle serials to the EEPROM.
- [ ] Linux with a monitor-mode Wi-Fi dongle: the Wi-Fi sensor on the Pi node; a BLE 5 dongle for Coded PHY Remote ID.
- [ ] A dish and LNA: real GOES HRIT and MetOp AHRPT passes (decoded on synthetic signals only); NOAA HRPT recordings; GK-2A LRIT; HRIT files whose lines span several packets, and stitching image segments.

## 2. Decoders

- [ ] Work through [docs/open-source-survey.md](docs/open-source-survey.md) § What to do first: every decoder still unchecked on a real recording gets one from the survey's list.
- [ ] RDS TMC: check quantifiers, supplementary information, length of route and start/stop times against a recording; supplementary codes outside the short own-wording list show as numbers.
- [ ] DVB-T single-frequency networks for 🎯 Position TDOA: per-transmitter delays from the channel impulse response (the cell id in TPS identifies no single site), emitted like DAB's `dab_tii`.
- [ ] DVB-T2 (Denmark uses T2; SDRangel): needs ETSI EN 302 755 first. Watching DVB-T in the app needs a licence-compatible video decoder (openh264 for H.264).
- [ ] LRPT: the 80k interleaved mode is checked only on synthetic soft bits; it needs a real recording. No openly licensed one was found: SatDump, meteor_decode and meteor_demod ship none, and the public Meteor repos hold only 72k IQ or decoded CADUs.
- [ ] Protocol catalogue: EnOcean, Sigfox, DECT NR+, a Wi-Fi beacon list from the SDR (only if worth it); Z-Wave Long Range (headers), wM-Bus N mode channel g (19.2 kbit/s 4-GFSK); BLE 2M/coded PHY, Zigbee 868/915 BPSK (SDRangel), a Zigbee network map; GNSS BeiDou B1I.
- [ ] Wi-SUN (`wisun`) and wM-Bus mode N are checked only against our own transmitter: no Wi-SUN network is in reach of the test site (the frames that failed their CRC on air were noise, now rejected) and nothing was heard at 169.43 MHz for mode N. Check the SUN-FSK bit orders and whitening on a recording of a real Wi-SUN network, and mode N on a real meter. Not built: SUN-FSK FEC frames (coded SFDs 0x6F4E/0x632D) and mode switch.
- [ ] tado° V3+ with the owner's network key: check the decryption and the record tags on a recording whose key is known, and put 6LoWPAN fragments (large messages) together.
- [ ] 868 MHz home automation, still missing: Homematic IP frame type (no published sync word, whitening or header layout); Lutron Clear Connect type A at 433.6 MHz (public notes give 62.5 kbaud, 8N1 bytes, sync FF FA DE and a CRC-16 with polynomial 0xCA0F, but no licensed or documented field offsets, CRC start value and coverage, deviation or example frames); WeatherFlow Tempest sensor-to-hub link (only the channel plan 902–912 MHz is public: modulation, data rate, sync, framing and check are unknown); real recordings for MAX!, Homematic, KNX RF and PCA 301.
- [ ] Cell scan follow-ups: the scan for LTE cells too weak for a MIB; the NR MIB checked on a real cell (so far only on generated signals; an indoor HackRF heard no sync block on n78: seven raster points from 3450.72 to 3750.24 MHz for 20 s each and a 2 s capture with the amplifier on held only noise; needs a 3.5 GHz or outdoor antenna).
- [ ] Check QPSK31/63, PSK125R/250R/500R, UAT FIS-B radar and airspace shapes (the dump978 sample has no rain or circles), aviation SELCAL and the radio clocks (DCF77, MSF, TDF, WWVB) on real recordings.
- [ ] UAT FIS-B (no usable source): segmented APDUs (long NOTAMs split over several uplinks), products 14–17, more than one graphic record per APDU, AGL polygons and line geometries, the parameter flag.
- [ ] FreeDV on air (checked on FreeDV's own off-air recording and on a test transmission made with its encoder, not yet live); its end-of-over callsign text (FreeDV Reporter's encoding, in freedv-backend, BSD-2); building librade on Windows (MinGW-w64).
- [ ] Mondrian HF digital voice, receive only (github.com/ibelinp/mondrian-vocoder, MIT, plain C99 with libm only): beside RADE in the FreeDV tab. 47 OFDM carriers 50 Hz apart from 350 to 2650 Hz in USB, 120 ms frames, Zadoff-Chu pilot chirps with alternating roots (tunes itself within ±200 Hz, locks in 0.2 s), an end marker that mutes at once. Port `c/mondrian.c` and `c/rx.inc` to Rust (or build the C with `cc`; list in THIRD_PARTY.md); its test vectors are in `c/testdata`. The weights (15 MB, Lite 3.2 MB, trained on CC BY 4.0 speech) are downloaded on request like librade, checked against the SHA-256 the README gives, never bundled. Show the signal number ("Mondrian 1"; the weights file only says which by its hash), SNR, tuning offset, callsign and grid, and its displays: constellation with SNR per carrier, the channel's impulse response, the search correlation. The station ID needs no weights (`docs/waveform.md`: FT8's 28-bit callsign and a 15-bit grid, CRC-11, rate-1/2 K=7 tail-biting code, 12-bit sync, 120 bits every 4.8 s at 25 bit/s), so the activity log can name stations even without the voice. M.
- [ ] Mondrian stations on hamdv.rfcake.com (its `docs/reporting.md`: the FreeDV Reporter's Socket.IO protocol at another address, mode `MONDRIAN1`): off until the user turns it on, says the map is public, reports only callsigns the receiver decoded, and never sends Mondrian to the FreeDV Reporter. S.
- [ ] Angel61 voice, Falcon 9 telemetry and RyFi (SDR++), EDACS and ProVoice voice and per-call WAV files (dsd-fme), JT65/JT9/FST4/Q65/MSK144 and selective SITOR-B (OpenWebRX+).
- [ ] Aircraft Doppler (`sdr-flyover`, `rustsdr flyover`, Workbench page): a terrain model for the observer's height (now a parameter, sea level by default), trains (horn and wheel tones on known lines) as a second source, and a check on a real recording with tracks of the same day.
- [ ] Satellite Doppler positioning (`satdoppler` channel, `rustsdr satfix`, 🎯 Position tab): Iridium ring alerts as measurements (the burst's frequency and time in the event, the burst matched to an Iridium element set by its Doppler); check on real 137 MHz passes (no recording here yet); Starlink and other wideband signals (needs a HackRF and more).
- [ ] Cubesats: BEESAT-1 and SMOG-P at 12500 Bd are checked on synthetic frames only (no recording in daniestevez/satellite-recordings).
- [ ] DVB-S2X, 16/32APSK, GSE and several streams for DATV, and HbbTV (SDRangel); SECAM in the ATV encoder.
- [ ] ISM: field decoding for the identify-only families (needs captures; list in KNOWLEDGE.md § ISM devices); X2D and other 868 MHz devices; CC2500 links.
- [ ] ISM not decoded or identified yet (no frame facts): DPM, Legrand CAD, Arlec RC10, Brel light switch, Mertik fireplace, Falmec hoods, BFT gate; blinds Faher DC305/DC307, Abalon BE301, Lanboo, Yooda.
- [ ] ISM sensors (no frame facts): Alecto V4, the older Auriol models (Auriol V3 Z32171A, Auriol Z31743), Tellstick T/H, Nodo slave sensors.
- [ ] ISM alarms and doorbells (no frame facts): smoke alarms (KD101, Diamant, Chacon 34126, Nexa 101LC, Alecto SA30/SA33; RM174RF has only a provisional layout), doorbells (Deltronic, RL-02, Heidemann HX, Elro DB270, Nexa LML-710, Plieger York, SilverCrest Z31370-TX, Friedland EVO/D515, Medion, Envivo, Synapse, Forrinx, IDK CAR-200, ELEC EDB-40), PIR/door/window sensors (Atlantic/Meiantech and Ajax Chub Varel sensors (their keyfob decodes), Aritech, Friedland DC4/DC44/DC55, Starlux, Lobeco NX-450N, ELMES, Sigmatek, Evology, Konig, YW security, Broadlink S1C).
- [ ] ISM 868 MHz: the X2D family (Tybox, Calybox, Deltia, TYXIA, X2D alarm/motion/smoke/shutter; identified only: its known layout is a guess with no check, needs a capture), Atlantic/Focus MD-210R (no frame facts), Smanos, Woonveilig, Egardia (no frame facts), WS3900 (no frame facts); heating thermostats (British Gas RC Plus, Drayton Digistat +2RF, Worcester Bosch DT10RF, Hager, Smartwares SH5-TDR-A; no frame facts).
- [ ] ISM 2.4 GHz: MiLight/LimitlessLED (PL1167 radio), Philips Living Colors gen 1 and Ikea Ansluta (CC2500): not nRF24 framing, so the `nrf24` decoder does not hear them; each needs its own sync word and checked frame facts. An nRF24 channel scan that steps the radio over 2400–2525 MHz (the card lists the channels where frames were heard).
- [ ] ISM tools: a regression corpus of real captures (needs captures).

## 3. App

- [ ] Conversation hunter: a second radio that listens while the first keeps sweeping (one radio now stops sweeping while it listens).
- [ ] Activity monitor: Parquet export (the only Rust writer is the large Apache Arrow `parquet` crate).
- [ ] Passive radar: GMSK demod-and-remodulate for a cleaner GSM reference with two receivers.
- [ ] Space weather: no MUF/E-skip (no documented SWPC JSON feed).
- [ ] Window (SDR++, SDRangel): more than two views tiled, and dragging tabs into a layout (two views side by side are done; egui_dock 0.23, MIT, supports egui 0.38).
- [ ] Map and space (SDRangel): radio astronomy (a hydrogen-line spectrometer, Radio JOVE at 20.1 MHz, VLF sferics and whistlers) and noise figure; a weather radar overlay (METARs are done). Map overlays: repeaters (RadioID's repeater list and the Signal ID wiki carry no positions, so they need another source), EiBi, other web SDRs (OpenWebRX+). Not planned: the 3D globe and imagery. Rotators on a local serial port go through rotctld (no serial-port code).
- [ ] Chat and callsign lookup (OpenWebRX+).
- [ ] Transcription: CUDA/Vulkan builds of Whisper.
- [ ] UX leftovers: drawn icons instead of emoji.
- [ ] Digital FPV from a ground station (RTP video and MAVLink), only if wanted.
- [ ] SDRangel long tail: PER tester, IoT and VISA instrument control, LimeRFE, jog dial (ShuttleXpress), a large frequency display with TTS, pager message routing, a connections view; Discord presence (SDR++, low value).

### Signal workbench (what URH, inspectrum and SigDigger have; receive side only)
- URH's generator and send become the HackRF signal generator and frame builder (§ 4). Its fuzzer and simulator only in conducted mode against your own device.

### Flowgraph (design and order in docs/specs/flowgraph.md)
- [ ] Long tail: impairment blocks, generic OFDM, wavelets, socket/ZeroMQ outputs, a per-instance sample-rate hook in `sdr-plugin-api`.
- [ ] The opened graphs ("Open as flowgraph") tested on golden recordings, not only on synthetic signals.
- [ ] Transmit blocks (modulators, encoders, radio sinks) behind `sdr_core::tx::check`, the gate the HackRF transmit core uses (§ 4).

## 4. Devices and remote

- [ ] Remote listening: Opus audio (browsers would decode it with WebCodecs, which needs HTTPS: `--tls`). Pure-Rust Opus encoders exist (rusty-opus, opus-pure, opus-rs: BSD-3-Clause; oxideav-opus: MIT) but are new single-maintainer crates; pick one only after a review of its code. UDP audio in stereo and audio over TCP (SDR++, gqrx); one output device per VFO (SDR++).
- [ ] MCP: drone/radar/DF need hardware.
- [ ] Network inputs: a SpyServer client (no public protocol description found: only its author's header without a licence, copied into other clients); the SDR++ Server's own source settings (its UI draw lists) and zstd-compressed samples; a KiwiSDR password and its frequency offset; KiwiSDR in the browser over its WebSocket; a UDP transport for nodes; raw IQ streams and the sound card as IQ in the browser.
- [ ] IQ out (SDRangel, SDR++): a remote sink with FEC.
- [ ] Input corrections (SDR++, gqrx, SDRangel): baseband filter on the MSi2500, SDRplay IF mode and notch (also rsp_tcp's antenna, notch and LNA state), Airspy HF+ AGC threshold, BladeRF bias tee.
- [ ] Native SDRplay RSP1A, RSP1B, RSP2, RSPduo, RSPdx(-R2) and nRSP-ST drivers, so SDRplay's closed API is no longer needed (today they go through SoapySDR and that API, and the Mini SDR driver leaves them out). Two open sources, both reusable: libmirisdr-6 (github.com/BertoldVdb/libmirisdr-6, C, GPL-2.0-or-later per file headers; `src/sdrplay.c`, `devices.c`, `gain.c`, `hard.c`, `tuner.c`, `baseband.c`; every model's filters, notches, bias-T, amplifier and pads, antenna ports, Hi-Z, RSPdx direct sampling below 2 MHz, both RSPduo tuners as two streams; RSP1A, RSP2 and RSPdx mapped on real receivers) with its replacement bridge firmware msi2500-pps (github.com/BertoldVdb/msi2500-pps, MIT, SDCC; loaded with request 0x44, started with 0x40), and OpenRSP (openrsp.dev source tarball, C++, GPL-3.0-or-later per file; RSP1B, RSP1A and RSPduo tested on hardware, the rest only in its emulator; its own firmware). Start from libmirisdr-6 (closer to our C-derived driver, more models checked), with the RSP1A first, checked against a real one; list what is ported in THIRD_PARTY.md. L.
- [ ] Mini SDR and RSP1: the receiver's own spurs, from OpenRSP's measured list (`src/core/dsp/DefaultNotchLines.h`, GPL-3.0-or-later: 231 lines near multiples of 12 and 24 MHz and on a 38.4 kHz grid): an optional 100 Hz notch for each at zero IF, or the same list given to the spur rules (§ 1). S–M.
- [ ] Mini SDR driver, from libmirisdr-6 and msi2500-pps (above): load the open firmware so the stream survives rate changes, start/stop and USB stalls without a reset, with markers that show exactly where samples were lost (gaps filled with zeros so timing holds); real modes that send one converter and halve the USB data, and the decimation bypass up to about 30 MS/s; rates down to about 3.5 kS/s through the tuner's low IF; up to 12 MS/s isochronous and about 27.5 MS/s bulk; frequency lists hopped inside the receiver for fast scans; samples time-stamped from a GNSS PPS on GPIO 0 (TDOA for 🎯 Position) or from the USB start of frame. The lost-sample markers and the halved data are the first things to try for the browser item in § 1. M each.
- [ ] Native Pluto, Lime and BladeRF drivers (today through SoapySDR; the ANTSDR E200/E310/E316, AD936x boards with Ethernet, speak the same iiod protocol). Pluto: libiio's USB backend (LGPL-2.1-or-later) speaks the iiod text protocol over bulk pipes of the interface named "IIO", so a pure-Rust driver is possible; sdr-usb needs interface-recipient requests, bulk OUT and a claim of that interface first. LimeSDR Mini: LimeSuite (Apache-2.0) has the facts, but the LMS7002M bring-up (CGEN and SX PLLs with VCO search, gains, filters and their calibration) plus the FT601 stream setup is thousands of lines to port. bladeRF: libbladeRF's files say LGPL-2.1-or-later, but four (`board/board.c`, `bladerf1/flash.c`, both `compatibility.c`) have no header and fall under COPYING's plain "LGPLv2.1": treat those as LGPL-2.1-only and do not copy from them (the FX3 firmware and FPGA are MIT); the host must load the FPGA image (a download from Nuand) unless it autoloads from flash, then the bladeRF 2.0's NIOS RFIC commands do the tuning. SDRplay v3 stays out: it needs SDRplay's closed API library. Not supported at all: FUNcube Pro/Pro+, Perseus, RFspace/NetSDR, Hermes Lite 2/HPSDR/Red Pitaya, Fobos, RFNM, Harogic, Aaronia Spectran, HydraSDR, DragonLabs, SDDC/RX888, KC SDR, XTRX, FreeSRP, UmTRX.
- [ ] rigctl: an allowlist if the server ever serves other hosts.
- [ ] A reverse API and a scripting API (SDRangel). The REST API is documented at `/api/docs` as a plain page, not SwaggerUI, so the server loads nothing from elsewhere.
- [ ] Pi node: A/B updates (a second root partition and signed update bundles: not small); the app and the browser build connecting to a node over its WebSocket port (`--ws`); the Pi's own Bluetooth in the presence counter.
- [ ] HackRF transmit for learning (TRANSMISSION.md § HackRF transmit for learning; rules in KNOWLEDGE.md), in this order:
  - [ ] HackRF transmit in the browser build (WebUSB bulk OUT), and the Transmit tab there.
  - [ ] Checked on air: a weak carrier in the 433 MHz SRD segment received by an RTL-SDR (`cargo test --release -p sdr-server on_air_carrier -- --ignored --nocapture`, not run yet), then each modulator into a cable with attenuators and RustSDR's own decoder on the other end.
  - [ ] Voice and digital-mode leftovers (files and the modes in the tree are done, `sdr_txmodes`): voice from the microphone; RDS on WFM (`sdr_dsp::rds::modulate` exists, a PS/PI setting is needed); M17 (no Codec 2 encoder or M17 modulator in the tree); beacons that repeat while armed.
  - [ ] ATV and DATV (DVB-S/S2; the QO-100 uplink needs an amplifier and a filter), spectrum painting.
  - [ ] Your own devices in the SRD segments: fixed-code OOK/FSK frames (PT2262, EV1527, Intertechno), a frame builder for the ISM decoders' own layouts, LoRa and Meshtastic/MeshCore to your own nodes, a BLE beacon of your own, ANT+ to your own watch, nRF24 to your own devices.
  - [ ] Conducted test signals for the receivers: DAB, DVB-T and the other broadcast generators the tests already have (`synth` modules), into a cable only.
  - [ ] Flowgraph transmit blocks (modulators, encoders, the HackRF sink) behind the same gate.

## 5. JS8Call

- [ ] Check against real JS8Call: WAV round trip both ways, also at low SNR with added noise (spec open question 2). Also check the WSJT-X UDP output, the N1MM broadcast and the new API messages against real listeners and clients.
- [ ] Decoder: early decodes in the browser build (they need a web worker).
- [ ] Composer: typeahead (the rig transmit path builds every frame before keying, so text typed later cannot join). The reply button's "three targets" were not found in JS8Call-improved's source (its Reply button has one target): find where they come from first. Repeating heartbeat and CQ and the Tune carrier are left out: they transmit without a click.
- [ ] Call activity: the relay-through icon (`⚟`, needs the relay path kept per station) and a "clear all activity" button.
- [ ] Intelligent HB ACK, `RETRIEVE MSG` push and waiting-message counts in MSGS?/HB/MSG replies: the JS8Call versions that have them were not read, so their rules are not known.
- [ ] TCI, DX Lab Commander and Ham Radio Deluxe back ends; sound card as receive input and a separate notification sound card; multiple instances and configurations; custom frequency descriptions; band hopping. Check the started rigctld, DTR/RTS PTT and split on a real rig.
- [ ] APRS-IS relaying of `@APRSIS CMD` messages and inbound APRS messages. Check JS8NET, APRS-IS and N3FJP against the real services.

## 6. Security research (own equipment only)

Receive-only; test only on equipment you own. This is not legal advice.
- [ ] Car-alarm remote identifier (`car_alarm_remote`, name only): tighten its timing gate on one real capture.

## 7. Release and repository

- [ ] macOS signing and notarisation (builds ship unsigned; right-click › Open).
- [ ] Windows code signing (SmartScreen warning); Windows packaging not yet verified.
- [ ] Linux packages beyond the .deb: Snap/Flatpak.
- [ ] Dependency majors to upgrade later: see `cargo outdated`.
- [ ] Ports: Android (SDR++, SDRangel), BSD (SDR++).

## 8. Quality

- [ ] Accessibility: try the app with a screen reader (VoiceOver, NVDA); the custom views are labelled.
- [ ] Golden tests on real recordings (`testdata/golden.sh`): ADS-B, FT8, cubesats, HFDL, aero, STD-C, VDL2, SARSAT, ISM, APT and APRS so far. Still open: DSC and DAB, the known gaps in testdata/README.md (VDL2 bursts that fade over the sync, second-generation SARSAT, URH's two-participant FSK capture); no open AIS or RDS recording found yet.
- [ ] ⏸ Secrets in the OS keychain: secrets.json is AES-encrypted with a built-in password, which only stops casual reading.

### Debt: `shortcut:` comments (223 in code)
Each names its limit and when to upgrade. `git grep -n "shortcut:" <path>`:
- [ ] `plugins/channels/dmr` (digital voice and trunking): 24, many `[U]` vendor layouts to check against real captures.
- [ ] `crates/sdr-app` (UI): 40.
- [ ] `plugins/channels/tetra`: 6 (ETSI clauses still to confirm).
- [ ] `crates/sdr-session`: 6.
- [ ] `plugins/channels/gnss`: 6.
- [ ] `plugins/channels/sonde` 4, `drm` 3, `ism` 21, `acars` 5.
- [ ] `crates/sdr-server` 4, `crates/sdr-dsp` 7, `crates/js8` 2, `crates/sdr-remoteid` 2, other crates 10.
- [ ] `plugins/channels/packets` 9, `dvbt` 3, `atv` 4, `cellscan` 3, `dab` 6, other channel plugins 27.
- [ ] Device plugins 19 (`rtlsdr` 3, `node` 3, `rtltcp` 2, `coherent` 2, `hackrf` 2, `airspy` 2, …); adapters 12 (`rig` 4, `packet` 1, `licences` 1, …).

## 9. Open questions

- [ ] Danish specifics the decoder pages left blank: which DAB blocks Danish ensembles use; which NAVTEX stations cover Danish waters; Danish DMR repeater frequencies; Danish pager networks; whether 2G GSM is still on air; Meshtastic/Z-Wave activity in Denmark.
- [ ] Repeater list country: default is Denmark; no offline country-from-location lookup yet. Add one?
- [ ] Artemis on macOS: set up a permanent `~/Artemis` copy, or leave it in a temp folder?
- [ ] Export back to DSD+ file formats (import only today)?
- [ ] Zigbee: decrypt with the user's own network key? Today only wM-Bus, Z-Wave and LoRa decrypt, each with a key the user entered.
- [ ] tado° pairing key: recover the network key from a recorded pairing, or only use a key the owner types in?
- [ ] Dockerfile: say `podman build` (the ignore file is already `.containerignore`) or keep `docker build`?
- [ ] Opus for remote listening: which pure-Rust encoder (see § 4), or keep PCM?
- [ ] Digital FPV from a ground station (§ 3): wanted at all?

## 10. From the knowledge sources (not started)

What the sources in KNOWLEDGE.md § Provenance have that RustSDR does not use yet, best value for effort first. Effort S/M/L. Check each source's file headers before porting code; GPL-2.0-only sources give ideas, not code.

- [ ] Real recordings as golden tests, fetched by `testdata/golden.sh` and never committed: WSJT-X's WSPR sample (GPL-3.0); sdrmm's JJY, WWVB and DCF77, Meteor HRPT, GOES HRIT, GPS L1, UAT, Horus v1–v3 and end-of-train files (GPL-3.0). sdrmm's ISM and most wM-Bus files have no licence: local use only. S each.
- [ ] FT8/FT4 ordered-statistics decoding after belief propagation, adapted from the OSD in `crates/js8`; a-priori decoding after that. M.
- [ ] LoRa soft-decision demapping and Hamming decoding, and implicit-header frames (gr-lora_sdr, GPL-3.0): about 1–2 dB at the sensitivity limit. M.
- [ ] TETRA speech: replace the simplified `plugins/channels/tetra/src/acelp.rs` with a decoder that matches the ETSI reference (OpenACELP, GPL-3.0, or mbelib-neo's TETRA decoder as the reference); codebook tables from the ETSI standard text. M.
- [ ] APRS/AX.25: parallel slicers with bit-flip retry, then FX.25 (ideas from Dire Wolf, GPL-2.0-or-later). M.
- [ ] SoapySDR bridge: per-stage gains, device settings (SDRplay notch and IF mode, bias tee), ppm and DC/IQ correction. S–M.
- [ ] `rustsdr test`: count dropped USB bytes exactly with the RTL2832U test-mode counter. S.
- [ ] Meteor LRPT RGB composites (123 and 125), north-up flip, then a map projection from the orbit data. S, then M.
- [ ] Meshtastic: more port numbers (traceroute, neighbour info, waypoint, map report, routing, power and air-quality telemetry), and the frequency slot computed from region and preset. S each.
- [ ] LoRaWAN header for sync word 0x34 frames: DevAddr hashed, payload left opaque. S.
- [ ] IQ files: read the centre frequency from the WAV `auxi` chunk and HDSDR file names. S.
- [ ] RDS: enhanced RadioText, RBDS call signs, PIN, and type-B groups when block 2 is lost (redsea, MIT); RDS2 and station logos later. S each, RDS2 L.
- [ ] DAB: SPI and slideshow carried in X-PAD; Journaline; check the 9 `[unverified]` MOT tags in `docs/specs/dab.md` against TS 101 499 and EN 301 234, which now download. S–M.
- [ ] RS41: calibrated humidity and pressure, XDATA (ozone sensors) and the configuration block (rs41mod.c, GPL-3.0; the calibration is cleanest from ra-firmware `src/rs41/rs41metrology.c` and `rs41calibconfig.c`, BSD-3-Clause). M.
- [ ] New device types: MRZ-H1/MP3-H1 sondes (rdz_ttgo_sonde `RX_FSK/src/MP3H.cpp`, GPL-2.0-or-later); Nissan, Schrader FSK, solar valve-cap and Jeep tyre sensors (rtl_433, GPL-2.0-or-later); the missing Victron BLE records (inverter, Smart Lithium, Multi RS, Lynx BMS, VE.Bus, DC energy meter; victron-ble, Unlicense). S each.
- [ ] rtl_433 flex decoder specs: an interpreter so users can add OOK/FSK devices and load `conf/*.conf` files. M.
- [ ] Space weather: F10.7, solar wind Bz and speed, the Kp forecast, D-RAP HF absorption and the aurora oval. S.
- [ ] Orbcomm on 137 MHz (from SatDump), its ephemeris feeding Satellite Doppler. M.
- [ ] ATS-Mini: the TS-2000 CAT or FM-DX back end of firmware 2.47+, for absolute tuning and RDS from the radio. M.
- [ ] Quansheng UV-K1 / UV-K5 V3 handheld as a source (like the ATS-Mini), from KScope (github.com/dobrishinov/uvk1-kscope, Apache-2.0; its `docs/PROTOCOL.md`): the radio runs F4HWN v7 with the KScope-PC app, which the user installs from KScope's release with UV Studio (linked, not bundled); RustSDR talks to it over the USB-C serial port, natively and by Web Serial. Frames `AB CD type len payload sum`: RANGE sweeps up to 1024 points at 2.5 kHz–1 MHz steps (8.33 kHz exact) and POINTS returns a level per point, drawn as spectrum and waterfall (levels, not I/Q: one frequency heard at a time, as fine as the radio's filter, dBm uncalibrated); CHANNELS and LISTNAME read the radio's 1024 memory channels and scan lists for a fast channel scan (about 250 a second) with a threshold per channel; LISTEN, SKIP, PAUSE, RX (FM, AM, USB, filter, gain), FM for its broadcast chip beside the sweep. Sound over the same cable (`A5 5A` frames, 12-bit at 9.6, 19.2 or 38.4 kHz, a sample index that shows lost samples, an optional raw discriminator output) into Listen and the decoders. Receive only (its PTT does nothing while the app runs); 18–630 and 840–1300 MHz. Tests against its radio emulator (github.com/dobrishinov/uvk1-app-bench, licence to check). M.
- [ ] Scanner thresholds from KScope: each channel's own threshold learned from its own noise (today one floor per sweep), channels noisy from the start kept from stopping the scan, a threshold that follows the noise or stays where it is dragged, carrying on a set time after a signal ends, and the heard list exported as CSV. S.
- [ ] FT4 start-offset check against WSJT-X's FT4 sample; FST4W for LF/MF. S, M.
- [ ] Smaller: airport frequencies from OurAirports on the Map; a DX-cluster telnet port for skimmer spots; GDL90 output for flight apps; DVB-T time, now/next and network name; DRM time and alternative frequencies; TETRA fragment reassembly and SDS character sets; SBAS/EGNOS; GSM cell broadcast; more radio clocks (JJY, BPC, CHU, WWV); Iridium IBC/ITL and ACARS over Iridium; KiwiSDR TDOA from the GPS time in each IQ frame (L).

### Radiosondes (from OpenWXSDR, rdz_ttgo_sonde and ra-firmware)
Read: OpenWXSDR (each file's own header decides: the files without one are MIT, those saying GPL-2.0 without "or later" and its web UI are ideas only; its decoders are ports of rs1729 and rdz_ttgo_sonde, so take those from the originals). Best value for effort first; details and constants in KNOWLEDGE.md § Provenance.
- [ ] Track plausibility filter: each frame against the last accepted one of the same serial (distance ≤ speed × 2 × dt + 500 m, height ≤ ascent × 2 × dt + 150 m, floors 10 and 8 m/s, 100 and 60 m/s without a velocity); a rejected frame never becomes the reference, three agreeing rejects become the new one, a serial is forgotten after 6 h; a new M10/M20 serial must match its pattern and be seen twice within 60 s. Today `sane()` checks absolute limits only and the RS41 skips even that. S.
- [ ] Each frame's own time, frequency, SNR and subtype for every type (RS41 block 0x7C GPS time, X-series block 0x82 UTC, M10 UTC = GPS − the leap-second byte at 0x1F, DFM sends UTC; a frame without its time block takes the last time plus the frame difference): needed by the three items below. S.
- [ ] Landing prediction on request: a button asks SondeHub's Tawhiri predictor and draws ascent, burst and landing on the map; a falling sonde uses burst = its height + 2 m and its descent rate scaled to sea level. S–M.
- [ ] auto_rx / Chasemapper UDP: the PAYLOAD_SUMMARY JSON out on port 55672 (shared with SO_REUSEPORT), for Chasemapper and other chase tools. S.
- [ ] RS41 extra fields: block 0x80 marks an encrypted RS41-SGM (show "encrypted" instead of "no position"), the subtype, the burst/kill timer, mainboard and firmware. S.
- [ ] iMet-1 and iMet-4 told apart by the frame counter (2 per second on an iMet-1), which closes the shortcut in `plugins/channels/sonde/src/imet4.rs` so IDs match SondeHub's. S.
- [ ] Nearby sondes on request: ask SondeHub's /sondes API by position and radius and list them with their frequencies, a click tunes. S.
- [ ] Gain step-down on overload: a channel ≥ 25 dB SNR whose sync catches ≥ 5 frames but decodes none in 15 s steps the gain down 6 dB (at most 20 dB below the setting) and back up 3 dB once quiet; a close sonde overloads the tuner while the ADC still reads about −30 dBFS, so clip detection misses it. S–M.
- [ ] SondeHub upload, opt-in with a callsign: gzip JSON array PUT to /sondes/telemetry, the listener PUT every 15 min, retry with backoff that honours Retry-After; never a frame without the sonde's own time. Ask SondeHub before going live and use their test flag while testing. M.
- [ ] Decode every sonde in the receiver's window at once: a channel per carrier ≥ 10 dB above the noise, closed after 120 s without a good frame, with a doubling cooldown for carriers that never decode (HFDL's whole-band decoding is the pattern). L.
- [ ] A sonde scan once the above exists: 400–406 MHz in four 2.4 MS/s segments, each tuned ±20 kHz off centre in turn to uncover the DC spike; a landing pin holds the segment while a sonde is below 3000 m, within 30 km and falling; the busiest channels learned with a 14-day half-life. M.
- [ ] Smaller: RS92 temperature, humidity and pressure; GPX track export; IQ recording of undecoded carriers with a pre-trigger ring (plain carriers dropped: > 90 % of the power within ±400 Hz); an SNR that stays steady across scan hops.
- [ ] Survey ra-firmware (github.com/einergehtnochrein/ra-firmware, BSD-3-Clause) for the types RustSDR lacks: LMS6, CF-06, GTH3, MTS01, Jinyang, PilotSonde, Windsond, Vikram, NCAR dropsondes.

### From qFT8 (features only)
Read: qFT8's web page and LICENSE (github.com/lquesada/qFT8): no source is published and it is "all rights reserved", so ideas only; the open sources named below are where code may come from. Best value for effort first.
- [ ] The fldigi keyboard modes, receive only: Olivia, Contestia, MFSK, DominoEX, THOR, MT63, Throb, FSQ, IFKP, Feld Hell (fldigi, GPL-3.0, may be ported), and RS ID, fldigi's short burst that names the mode that follows, so the app can switch to it. M, S each once the first is in.
- [ ] QRSS, DFCW and slow-Hell beacons: a slow waterfall that integrates for seconds to minutes around the grabber frequencies (10.140 MHz and others), as QRSS grabbers show. S.
- [ ] SAME / EAS weather-alert headers (162 MHz weather radio: AFSK 520.83 baud, `ZCZC-ORG-EEE-PSSCCC+TTTT-JJJHHMM-LLLLLLLL-`, the public 47 CFR § 11.31 layout). S.
- [ ] CQ and ITU zones on the Map, and each station's zone and DXCC entity beside it (zone outlines: hamradio-zones-geojson, MIT, downloaded on request; entities from cty.dat, already loaded). S.
- [ ] A MUF and foF2 map from the CCIR coefficients (CCIR Report 340, as distributed with the International Reference Ionosphere; downloaded on request; check the IRI notice first): closes "no MUF/E-skip" in § 3. M.
- [ ] Meteor showers: which are active, their rates and where the radiant is, from published shower parameters, for meteor-scatter listening. Add each radiant's altitude through the night, taken at the midpoint of the great circle between receiver and transmitter (where forward scatter happens), with rising, high and setting windows (20–55°, above 65°, 55–20° as in the protocol above), and the expected rate beside the counted one from the echo counter below. S.
- [ ] Meteor-scatter echo counter (port of the eirvane.com meteor station's frozen protocol v3, Zenodo record 25150077: text CC BY 4.0, Python scripts MIT in `fichiers_figes.zip`: `scripts/graves_analyse.py` detection, `scripts/graves_verification.py` verdicts, `fenetres_radiant.py` windows; list in THIRD_PARTY.md when ported): an RTL-SDR on the GRAVES radar (143.050 MHz, tuned 1 kHz low in USB so echoes sound near 1 kHz; or any other distant carrier the user names). From the audio: a 0.1 s Hann spectrogram (10 Hz bins) smoothed over 3×3 bins; a candidate is one connected patch above 4.5× the background (the median over 60 s) in 780–1080 Hz, at most 300 Hz wide, with a peak 14 dB or more over it; candidates less than 2 s apart merge. Two control bands where the radar cannot appear (500–650 and 1350–1500 Hz) reject broadband noise, level steps and interference, and each candidate is marked clear, doubtful or rejected (checked ±0.5 s at 50 ms steps: rejected if the wideband level, the median of 100–3900 Hz without ±100 Hz around the carrier, is 3 dB over its ±60 s median, a control band reaches 14 dB, or the wideband level steps 2 dB between the 10 s before and after; doubtful at 1.5 dB, 10 dB, 1 dB or a −6 dB width over 50 Hz). Steady lines (a bin's background 3 dB over the median of its 9 neighbours) are masked first; the control bands, as wide as the search band, give the false-alarm count to subtract. Shows a table (time, SNR, duration, pitch), hourly counts, a spectrogram and a 5 s sound clip of the strongest; exports hourly counts in the RMOB format for the RMOB network (off until the user turns it on); runs from the Schedule for whole nights and on the Pi node; compares a night with reference nights by the protocol's test (one-sided exact conditional binomial test stratified in 30 min slots, gaps over 5 min removed, at least 80 % coverage), answering "was tonight's rate really higher?". Besides meteors the radar's reflections show aircraft (slow Doppler curves over seconds to minutes) and satellites (a large Doppler sweep): label those by matching ADS-B aircraft heard at the same time and satellite passes from the orbit data the app already has, instead of counting them as meteors. A level-against-time plot beside the spectrogram, to count and shape echoes. Advice in the antenna helper: 2 m amateur signals near 145 MHz overload the dongle; an FM trap and a horizontal V-dipole helped. M.
- [ ] Meteor radio station mode (as FRIPON's radio stations work): record the GRAVES band all day to a disk ring kept for a week (I/Q at 192 kS/s, or only the 8 kHz audio), and cut a clip around any event time: an echo the counter found, a time the user types, or a fireball listed by a camera network (fireball.fripon.org, the Global Meteor Network), fetched on request only because their data terms are not stated. Today the app keeps the last minute in memory only. The antenna helper gets FRIPON's choice for GRAVES: a vertical ground plane (all directions, so back- and forward-scatter both). S–M.
- [ ] A heard log for every decoder (call, mode, band, time, receiver), exported as ADIF or CSV, with the SOTA SWL format. S–M.
- [ ] POTA, SOTA and WWFF spots and references on the Map, fetched on request from their public APIs. S.
- [ ] HamDRM (digital SSTV pictures on a DRM-like OFDM) on top of the DRM decoder. M.
- [ ] HF data monitoring, receive only: SITOR-A/AMTOR ARQ and FEC, PACTOR-I, ARDOP, ALE 2G (openALE, MIT). M each.
- [ ] VDES ASM (ITU-R M.2092) beside AIS. M.
- [ ] Inputs: multicast RTP from ka9q-radio, FlexRadio DAX IQ, a sound card as I/Q input (SoftRock, FUNcube Pro; FRIPON's 25 meteor radio stations use the FUNcube Pro+ at 192 kS/s; the PMSDR, which Hesperos DX uses for HF), the IC-R8600's I/Q over USB, HydraSDR RFOne. S–M each.
- [ ] Rig back ends for JS8: Icom LAN (wfview, GPL-3.0, has the protocol), Kenwood LAN, Elecraft K4 Ethernet, a serial port over the network (RFC 2217), Bluetooth serial. M.
- [ ] Files over the keyboard modes, receive only, once those exist: FLAMP blocks and flmsg forms (ICS-213). S.
- [ ] Smaller: JT4 and PI4 next to the WSJT modes in § 2; qFT8's own LQ8 family only if its paper gives the full layout; awards from your own log (stars per mode, band, DXCC and grid, also for what you heard); loran-C and DGPS beacons; QSO uploads to QRZ, LoTW, eQSL, Club Log and Wavelog for JS8 QSOs, opt-in.

### From Air Watch (passive Wi-Fi and BLE attack watch)
Read: github.com/Amarprojunior125/airwatch (MIT; `docs/DETECTIONS.md`, `airwatch/wifi/detector.py`, `airwatch/ble/signatures.py`); rules and code may be reused, listed in THIRD_PARTY.md when ported. Everything stays passive and shows networks and devices by their session number or hash, never an address.
- [ ] Wi-Fi attack watch on the monitor-mode sensor (Linux, and the Pi node): parse every management subtype in `adapters/wifi` (today beacons and NAN only), then rolling-window rules with medium, high and critical levels: deauthentication and disassociation bursts, broadcast ones, one sender kicking 3 or more stations, authentication, association and probe floods, RTS, control, action and management floods, fragmented management frames, odd authentication algorithms; reason codes named (7 "class 3 frame from unassociated station" is the usual tool). M.
- [ ] Rogue access points: learn the networks around for 90 s, then flag an evil twin (a known name on a new access point with weaker security, or 12 dB or more stronger), a clone, a security downgrade (WPA to open or WEP, WPA3 to WPA2; RSN AKM 2 is PSK, 8 is SAE), one access point on two channels, a renamed access point, one access point sending 5 or more names (SSID flood), Karma (probe responses for many names), beacon floods, probe responses to broadcast, and WEP networks. Relearn on a press. M.
- [ ] BLE popup spam and floods in the Bluetooth tab: families by company and Apple advert type (proximity pairing 0x07, AirDrop 0x05, AirPlay 0x09, Handoff 0x0C, Nearby Action 0x10 and others; Samsung 0x0075, Microsoft Swift Pair 0x0006, Google Fast Pair 0x00E0 or service FE2C); a family burst from 3 or more devices, the same payload from 3 or more devices (hash of maker data, service data, services and name, without the address), address churn, one name from many devices, a cloned iBeacon, Eddystone and beacon floods. Its thresholds were tuned against real false alarms (Swift Pair needs 6 or more devices; one AirPods case alone stays medium). Fits the hashed identities. S–M.
- [ ] Alerts for these: a cooldown per alert and level (info 300 s down to critical 15 s), a higher level breaking through, acknowledged without being deleted; to notices and MQTT. S.
- [ ] Pi node status on a 1.44-inch ST7735S LCD HAT (Waveshare's MIT driver, as in Air Watch's `airwatch/hardware`): node state, the strongest signal, the last alert. S.

### From Hesperos DX (unattended scanner and satellite recorder on a Pi)
Read: github.com/do1gmt/hesperos-dx (GPL-3.0, Python; README and the scripts named below); code may be ported, listed in THIRD_PARTY.md when it is. Its decoders (FT8/FT4, CW, RTTY, APRS, POCSAG, SSTV, NAVTEX, weather fax, RDS with TMC) RustSDR has already.
- [ ] NCDXF beacons checked by their pattern, not only by the clock (`bin/ncdxf.py`): each 10 s slot is the callsign in Morse at 54 ms a dot and 100 W, then four 1 s dashes at 100, 10, 1 and 0.1 W; correlate the expected on/off pattern over a −0.4 to +1 s offset, accept at 0.55 (4000 synthetic other signals reached 0.51) and only if that beacon's callsign fits better than every other's. Gives a chart of which beacons are heard on which band at which power step. S–M.
- [ ] VHF and UHF beacons near the user: the IARU Region 1 beacon list (github.com/IARU-R1-C5/beacons; data, so download on request, no keepers' names) filtered by distance from the user's grid and by the radio's range, listened to in turn, PI4 decoded where they send it (see the qFT8 smaller item). M.
- [ ] Band opening alert (`bin/bandopen.py`): report once when FT8/FT4 stations are heard on a band again after 1–6 h of quiet, from 3–20 stations or one beyond a distance, and only if the band was really listened to in both halves of the quiet time (a band not listened to is not "quiet"). S.
- [ ] Watch list on decodes: a callsign pattern (`W1*`), DX beyond N km, a frequency or an event (SSTV from the ISS), reported once per quiet time to notices and MQTT, and optionally pushed to the phone through ntfy or Telegram (opt-in; the token kept like the other keys). S–M.
- [ ] Data signals named in SSB (`bin/datasig.py`): a block at least 300 Hz wide and 6 dB over the floor with a flat top (60 % of its width within 3 dB), steep edges (10 dB within 350 Hz), nearly no pauses and no syllable rhythm is data, not speech; one tone at a time is FSK/MFSK, several at once multicarrier with the spacing when it shows; one tone between 1.35 and 2.45 kHz is a picture (SSTV, fax). A live hint in Listen beside "What is this signal?". S.
- [ ] Tropo forecast for VHF/UHF (`bin/tropo.py`): from Open-Meteo's pressure levels (keyless, CC BY 4.0; only the grid square's centre is sent), the refractivity N per height (ITU-R P.453) and its steepest gradient in the lowest 2 km: about −40 N/km is normal, −79 bends strongly, −157 ducts. Off by default, fetched on request, every 3 h at most. S–M.
- [ ] SSTV events: ISS SSTV dates read from the Libre Space forum's and AMSAT-UK's RSS (on request), plus the user's own (satellite or ground events such as an SSTV marathon), a notice before each; a listener log of the callsigns on received pictures, exported as ADIF. The narrow MMSSTV modes MP73-N, MP110-N, MP140-N, MC110-N, MC140-N and MC180-N (2044–2300 Hz video, 1900 Hz sync, N-VIS header, detuning taken from the header tones) on 30 m and elsewhere. M.
- [ ] Satellite passes that overlap: choose by a score (priority × 10, elevation, time since the satellite was last recorded, a penalty for satellites silent for many passes), and record up to three at once when their channels fit in one receive window, each with its own Doppler; start 15 s before rise. M.
- [ ] Decodes marked "overloaded" when the input clipped (in 10 % or more of the seconds over 0.2 % of the samples at the limit), with the peak share; explains striped pictures and lost frames. S.
- [ ] Monitor hits kept with their I/Q, so an SSB hit can be retuned in 10 Hz steps and its sideband switched afterwards; notes and "keep" per hit; staying on a repeater until the QSO ends. Band profiles by weekday and time with a validity period (a contest weekend). Check against what the Monitor and Schedule do now. M.
- [ ] Broadcast schedule (EiBi, eibispace.de; data, download on request): the station on the tuned frequency and what is on air now in Listen, and a scan of the scheduled broadcasts that logs which were heard per band. S.
- [ ] Pi node care: the system drive's daily write load and wear, waiting after a power cut before restarting jobs, Wi-Fi that repairs itself, a spare dongle that steps in when the main one fails. S each.

### GNSS interference map from RustSDR's own receivers (and NORN's data beside it)
RustSDR measures it itself: every receiver (the desktop, `rustsdr serve`, each node) runs the detectors below, the results are kept as map cells per hour and per day, served by RustSDR's own API and drawn on the Map. Several nodes in different places fill the map; nothing leaves the user's own machines unless they switch sharing on.
- [ ] Detectors, from signals RustSDR already decodes: ADS-B aircraft whose position quality drops (NIC and NACp, already decoded in `plugins/channels/adsb/src/modes.rs`; thresholds in Settings) and whose GNSS height drifts from the barometric one (the difference airborne velocity messages carry); AIS ships whose positions jump faster than a ship can move, circle, land on shore or pile up on one spot with other ships; the GNSS channel's C/N0 falling on every satellite at once and its noise floor rising; a fixed station's own fix wandering from its surveyed spot, or its clock jumping (spoofing signs). Each sign with a start and an end, as an episode. M.
- [ ] L1/L2/L5 band watch on a spare receiver or node: the noise floor around 1575.42, 1227.60 and 1176.45 MHz over time, and swept-chirp jammers recognised in the waterfall (a line sweeping tens of MHz many times a second). S–M.
- [ ] Cells: aircraft, ships and stations counted per cell (the Map's coverage heat-map cells) per hour and per day, with the share degraded and a level (none, some, much); a bounded file ring (days kept set in Settings), so a node runs for months. S.
- [ ] RustSDR's own API: `GET /api/interference?from=&to=&bbox=` on `rustsdr serve` and the node returns the cells and episodes as GeoJSON, plus hourly and daily GeoJSON files to download; behind the existing token, listed in `/api/docs`; also published to the user's MQTT broker. S.
- [ ] Gathered from remote radios: the desktop pulls the cells from each of the user's nodes (the node link it already has) and merges them, every cell keeping which station measured what; a station's position is never sent beyond its cell. Optional sharing with other RustSDR users is off by default and sends cells only. M.
- [ ] Map layer: cells coloured by level with a time slider (hour, day), a cell's popup (aircraft and ships seen, how many degraded, which stations), the episode list, and a notice or MQTT alert when a cell near the user turns bad. S–M.
- [ ] NORN on the same layer (worldwideais.org/norn: Worldwide AIS Network's planned open map of GNSS jamming and spoofing at sea level, from shore stations with AIS and precise GNSS receivers that the company lends to hosts; data to be CC BY 4.0 as hourly and daily GeoJSON and Parquet plus a free API with a key; map code Apache-2.0; not live yet, the map is announced for late next year; own measurements cannot be sent to it). When it publishes: fetch on request, credit Worldwide AIS Network ApS, show it beside RustSDR's own cells; check its terms again at launch. S.
- [ ] Band disturbances from remote receivers: each node (and, on request, public KiwiSDRs whose owners allow it) reports its noise floor per band and strong new carriers over time, through the same cells, API and Map layer. S–M.

### From digital-radio-monitor (digital voice recorder for RTL-SDR)
Read: github.com/arthurtumanyan/digital-radio-monitor (GPL-3.0, Python; README); code may be ported, listed in THIRD_PARTY.md when it is. Its decoding is dsd-fme; RustSDR has its own DMR, P25 and NXDN.
- [ ] One file per digital-voice call with its talkgroup, radio ID, slot and encryption and emergency flags beside it; drop calls under a minimum length, split long ones, delete encrypted ones (nothing to hear); keep N days or N GB. A scanner-style player over the recorded calls: hold one talkgroup, avoid others, replay the last. M.
- [ ] Alert rules on calls: talkgroup, radio ID, a talkgroup tag or category, the radio's emergency flag, and words in the transcript (emergency keywords), each with its own sound, to notices, MQTT and a webhook. S.
- [ ] Talkgroup and radio-ID names imported from CSV: dsd-fme `group.csv`, trunk-recorder, RadioReference exports, unit tags; and exported. S.
- [ ] A centre for several receivers on one dongle: at least 20 kHz from the DC spike, and every receiver's mirror image (2 × centre − f; an RTL-SDR rejects it by only 25–40 dB) at least 25 kHz from every other receiver (`pick_center` in `server/channelizer.py`); offered when receivers are added or "fit all receivers" is pressed. S.
- [ ] Squelch in front of the decoders with 0.5 s pre-roll and 1.5 s hang (saves CPU on quiet channels); a watchdog that restarts the radio when samples keep dropping. S.
- [ ] Prometheus `/metrics` on `rustsdr serve` and the node (channel health, decodes, calls, alerts, drops), behind the existing token. S.
- [ ] Uploads of finished calls to Rdio Scanner, OpenMHz or Broadcastify Calls, per talkgroup allow and deny; off by default and only where sharing such recordings is legal. S–M.

### From JR-D Receiver (closed, paid; features only)
Read: jrd.enactive-systems.com (home and docs pages; no source or open licence stated, licence keys sold): a decoder for Japanese train radio. The protocol itself is not planned (no open specification, and Japanese law forbids disclosing intercepted content).
- [ ] Per channel, the decode rate and signal level over the last 10 s against the noise, in one table, so a weak or mistuned channel shows at once. S.
- [ ] IQ recording only while a receiver's squelch is open (with the same pre-roll), and logs that roll over at a set hour of the day rather than at midnight. S.

### Radio astronomy: hydrogen line and narrowband drift search (from Aquila and Cold Case)
Read: github.com/ayushman-t/aquila-radio-astronomy (GPL-3.0-or-later, Python: README, `hline.py`, `survey.py`, `curate.py`, `spur.py`, `inject.py`, `lsr.py` headers) and github.com/luizpersechini/cold-case-seti (MIT, Python) with coldcaseseti.org; code from both may be ported and listed in THIRD_PARTY.md when it is. RustSDR has no radio-astronomy tab yet (the SDRangel "Map and space" item names a hydrogen-line spectrometer: this is it).
- [ ] Hydrogen-line tab: 1024 channels, one averaged row a second, frequency switching (the line, then a tuning 2–3 MHz higher with no hydrogen, three parts to one; their ratio cancels the receiver's band shape), the result in dB above a straight baseline beside the raw plot; a receiver-only calibration scan with a 50 Ω terminator on the LNA input (never the sky); velocities against the local standard of rest (Earth's orbit, spin and the standard solar motion, low-precision formulas, about 0.05 km/s; `lsr.py`); scans saved in the virgo format; a live band-power strip while the dish is turned. M.
- [ ] Narrowband drift search: 150 s blocks through a 2^20-point FFT (a few Hz a channel); each channel divided by the geometric mean of its median over this block and the previous one (no older than 30 min), so the passband and fixed lines flatten while drifting signals and short bursts survive; lines steady in every row go to a carrier list; every integer channel shift across the block tried (de-Doppler); hits logged with drift, width and rows; with the search on, every fourth block is the hydrogen-line reference. Raw samples never reach the disk, memory is fixed and disk use capped (hit tables, a thumbnail per block, small snippets around the strongest hits). M–L.
- [ ] A learned spur mask (a bin that hits at the same place without drift in 3 of the last 12 blocks is the instrument's, blanked before the search; `spur.py`) and a test signal added to the receiver's own samples (sky frequency, drift, amplitude, a Gaussian rise and fall like a source crossing the beam, repeating each sidereal day; every touched block marked so it is never taken for real; `inject.py`). S.
- [ ] Hit tiers (`curate.py`): A on a multi-block track drifting against the receiver's own reference and rising and falling like a beam crossing; B weaker or one block; C the rest; excluded: seen at widely separated times of one day (a parked dish sees a sky position once a day), flat against the LO, at a blanked band edge, or on the receiver's switching-supply comb (kept in an on-comb review list). S–M.
- [ ] Cold Case's written rules, each closing a hit by name: present with the dish pointed away (on/off scans, three each); companions at a round-number spacing (a clock comb) or harmonics of one clock; the same frequency and drift toward other targets, within 30 minutes or on other days; a burst rather than a steady tone (nothing left without its strongest 18 s); a fine comb 200–1000 Hz apart; a navigation satellite's Doppler curve predicted from its orbit and published carrier (`sdr-sat` has the orbits); each rule's false-closure rate measured with injected signals. S–M.
- [ ] A local interference atlas: each emitter at the user's station as a card with a rule (a comb f0 + n·Δ, the harmonics of a clock, a band) that names its lines in the waterfall, the hits and the spur rules (`crates/sdr-session/src/relate.rs`). S.
- [ ] Remote astronomy nodes: the node's live waterfall, plots, hit tables and log in the desktop, a daily data cap for metered links, and calibration queued from the desktop. S.

### From OpenDial-DAB, SDR-Receiver, RAQIA and SoapyFL2K
Read: github.com/ferrellsl/OpenDial-DAB (GPL-3.0; README and release notes); ham-radio-apps.com SDR-Receiver 1.22 news and product pages (closed, macOS); raqiasdr.com (closed, paid; its RTL-SDR driver builds on webrtlsdr, Apache-2.0); github.com/aeburriel/SoapyFL2K (GPL-3.0; README).
- [ ] DAB cover art online, off by default (OpenDial-DAB): for stations whose slideshow has no song picture, look up artist and title (from DL Plus, else DLS reading "Artist - Title" or "Title by Artist", skipping lines with a web address, phone number or e-mail) at the iTunes Search API, then MusicBrainz and the Cover Art Archive; the station's own art wins (a slide counts as the song's when it first arrived during that song and was never seen with another); only artist and title are sent; a cache (50 MB, 30 days) and "block this picture". S.
- [ ] Fast channel scan (SDR-Receiver): check every list channel inside the received bandwidth at once from the spectrum, then retune by about that bandwidth (the air band in 3 steps at 10 MS/s instead of one channel at a time); a hits table with level, count and last heard, double-click to tune, store as a memory. S–M.
- [ ] Right-click menu on the spectrum and waterfall (SDR-Receiver): tune here, add a memory, analyse the signal, stations here (channel lists, EiBi), copy the frequency; today right-click only sets a marker. S.
- [ ] Radiosondes: every sonde in 400–406 MHz decoded at once from one wide capture, balloon bursts as events with the burst point on the Map (SDR-Receiver). S–M.
- [ ] Field-strength log in dBµV/m to CSV with the antenna factor and cable loss entered (SDR-Receiver). S.
- [ ] Airband scanning by airport (RAQIA): the airport frequencies (OurAirports, in a "Smaller" item above) as scan groups, scan or skip a whole airport, approach and centre groups, 25 and 8.33 kHz spacing, a busy channel winning when two speak at once; "optimise gain" that tries each gain step on the scanned channels and keeps the best SNR without overload; one plain-language line per ACARS message label; "my station" for ADS-B: range by direction (a polar plot), the farthest aircraft, busiest hours, before/after when the antenna changes. M.
- [ ] Fast retune on RTL-SDR (RAQIA's numbers: a channel switch in 26 ms, no leftover sound): samples still buffered from the old frequency dropped at retune so the new channel's audio starts clean. S.
- [ ] HackRF transmit polish (SoapyFL2K): a click-free linear fade in and out at start and stop, a prebuffer before the first sample and a bounded drain at stop, TPDF dither (with optional noise shaping) when quantising to 8 bits, and underflow counts shown. The FL2000 VGA adapter itself is not added as a transmitter (an unfiltered 8-bit DAC that sends images at every k × rate ± f). S.

### From Pavel's SDR Lab (OFDM sync, AD936x boards, multichannel calibration)
Read: github.com/upv/Pavel-s_SDR (MIT; README, `Code_TT/zc_part2.py`, `nr_pusch_e316/README.md`); the report in `docs/publications/5g-testbed-part-1/` is CC BY 4.0. Code may be ported and listed in THIRD_PARTY.md when it is. Receiving phones' uplink stays out of scope (KNOWLEDGE.md § scope); these items work on generated signals, the user's own recordings and AD936x digital loopback (no RF).
- [ ] OFDM timing and frequency offset in the Analyser: the cyclic-prefix maximum-likelihood estimate (argmax of |γ(d)| − ρΦ(d); the carrier offset from the angle of γ at that point, in subcarriers) beside today's cyclic-prefix autocorrelation peak, so an unknown OFDM signal gets its symbol start and offset as well as its spacing and guard. S.
- [ ] Zadoff–Chu preamble search as a shared `sdr-dsp` helper (root and length given, correlation peak, timing and offset), used by the LTE/NR cell search and DroneID that each carry their own today. S.
- [ ] OFDM lab tab: a known test frame (Zadoff–Chu preamble, OFDM symbols with pilots, a noise-only guard) generated in software or sent by the user's own HackRF under the transmit gate into a dummy load, received back, with channel estimates (least squares, windowed, LMMSE), the equalised constellation, EVM and BER, and impairments (offset, delay, noise) added on purpose; SDR Lab's MIT impaired test capture as a fixture. M.
- [ ] Native ANTSDR E310/E316 (AD9361 boards on Ethernet with Pluto firmware) through the native Pluto driver in § 4, with AD936x digital loopback as a self-test that sends nothing. S.
- [ ] Multichannel phase calibration for 8 channels and beyond from the testbed report (CC BY 4.0, read before porting), for the coherent receiver plugin (`plugins/devices/coherent`) once boards with more than two channels are supported. M.

### From Layer400 (community drone network; closed, read only)
Read: layer400.com (home, features, developers and hardware pages) and rtl-sdr.com's article on its r/RTLSDR post (the post itself could not be fetched). Free service, receiver software for ARM64 Linux with no licence or source stated; ideas only.
- [ ] Track state on every Map object (live, coasting, ended) with the age of the last reception, and "heard by N stations" when the user's nodes hear the same drone, aircraft or ship. S.
- [ ] Remote ID test broadcasts kept apart from real flights; emergency status from Remote ID shown in red with the path. S.
- [ ] Short-term path prediction (up to 30 s ahead) for drones and aircraft, swarm detection (several drones moving together for a while), and drone–aircraft separation, observed and projected; review aids only, never a collision warning. M.
- [ ] Watch areas on the Map (circle, polygon, corridor) with notices, MQTT and a webhook when a drone or low aircraft enters. S.
- [ ] Spoofed Remote ID flags: a drone whose position moves impossibly, contradicts its signal level, or appears at several stations with levels that do not fit; the MIT `remoteid` crate (crates.io; repository not reachable when read) is a lead, read before reusing. S–M.
- [ ] Drone links without Remote ID, from a HackRF (Layer400's "SENSE": DJI DroneID, analog FPV video previews, RF fingerprints of encrypted control and video links by burst timing, bandwidth and hopping); RustSDR has DJI DroneID and the FPV scan, so this is the fingerprint table and a "known link type" label, receive only. M.

### From OnAir (GPL-3.0-or-later with an attribution term)
Read: rtl-sdr.com's article and github.com/adswill/OnAir-SDR (README, ARCHITECTURE.md). Its licence adds a GPL section 7(b) term: works using its code keep an attribution line in their About or licence screen; that is compatible, and RustSDR's About would carry it if code is taken.
- [ ] Sources RustSDR lacks: Hermes Lite 2, Red Pitaya, RX888, RFNM and Fobos; TCI and SDR++ server as network sources; two-channel WAV and cu16 as IQ files. One item per source when hardware is at hand. M each.
- [ ] A network tuner for TV: DVB-T services offered as an M3U playlist with XMLTV guide data (HDHomeRun-style), so media players can watch through `rustsdr serve`. M.
- [ ] Its 400+ modes as a checklist: compare its mode list with RustSDR's catalogue and add the missing ones that have open specifications as separate items. S.

### From OpenDial (HD Radio and analog for RTL-SDR, GPL-3.0) and Airwaves (GPL-3.0)
Read: github.com/ferrellsl/OpenDial (README and release notes) and github.com/cartertemm/airwaves (README and file list). Both play HD Radio through nrsc5.
- [ ] HD Radio (NRSC-5, FM and AM hybrid): nrsc5 (GPL-3.0) as an optional library found at run time, not bundled, like faad2 for DAB: HD1–HD8 programs, station name, song, logo and album art, and a blend with the analog signal (time and level aligned after about 10 s, the HD audio decoded 2.5 s ahead so a dropout is known before it is heard, the dongle's clock drift measured against the station's and corrected); after 30 s without HD look again only 3 s in every 30. L.
- [ ] AM stereo (C-QUAM) beside the synchronous AM detector, and the right de-emphasis per band plan (75 or 50 µs). S.
- [ ] FM RadioText Plus (RT+) artist and title tags, and the optional cover-art lookup (off by default) for RT+ as for DAB DL Plus; after 15 s on analog show the RDS song instead of the last digital one. S.
- [ ] Album-art and slide blocking: right-click a picture to block it (stations send ads as art), and a list to clear. S.
- [ ] NOAA Weather Radio SAME alerts (Airwaves): the 520.83 baud AFSK header (ZCZC … NNNN, three times), event codes, areas and times, as notices and MQTT. S.
- [ ] Audio casting to network speakers (Sonos, AirPlay) and a web player with media-session keys (Airwaves); off by default. M.

### From pi-radar (HLK-LD2450 24 GHz radar sensor, MIT)
Read: github.com/jpekala/pi-radar (README, `radar.py`); code may be ported and listed in THIRD_PARTY.md when it is.
- [ ] HLK-LD2450 as a sensor in the Radar tab: serial at 256000 baud, frames `AA FF 03 00`, three 8-byte targets (x, y, speed in cm/s, resolution; little-endian, bit 15 set means positive, the rest the magnitude), tail `55 CC`; a plan view with coverage wedges, trails, a 90° rotation, a front and a rear sensor, and the raw frame as JSON; to MQTT. S.

### From two papers on what passive receivers learn (both CC BY-NC-ND 4.0; ideas only)
Read: arXiv 2608.05247 (control channels of TETRA, TETRAPOL and P25) and arXiv 2609.27803 (time patterns of sub-GHz devices). Their inferences over time are planned too, kept on the user's own machines: stored IDs are salted hashes (as in the Bluetooth tab), history has a retention set in Settings, rolling codes and counters are never shown, and nothing goes beyond the user's own broker.
- [ ] Trunked systems over time (2608.05247): sites and neighbour cells on the Map from system and neighbour broadcasts; talkgroup activity per hour and site; the share of clear and encrypted calls per system and talkgroup; key-index changes as epochs (when keys roll); radio IDs' registrations and location updates per cell over time (unit movements); talkgroups heard together and radios that join the same talkgroups, as a graph (organisation). M.
- [ ] Sub-GHz device patterns (2609.27803): presence per device type by hour of day and season as a heat map; tyre sensors grouped into vehicles (IDs heard together again and again, sequential IDs, levels that rise and fall together); remote-control presses within a few seconds of each other grouped as one action, and such actions grouped into households by time pattern; clustering on time features (k-means, DBSCAN). Uses: the "own devices" view below, and a follower warning like the Bluetooth tracker detection: a vehicle (a tyre-sensor group) heard at several of the user's places and times. M.
- [ ] Trunked calls from the start: with the voice channel inside a wide capture, keep a short IQ ring per capture and, when a grant arrives, decode the voice channel from the samples buffered before it, so no call loses its first syllables (`crates/sdr-session/src/trunk.rs`). M.
- [ ] One polyphase channeliser for a wide capture feeding every control-channel decoder in it, each in its own worker. M.
- [ ] TETRAPOL control channel (GMSK, 8 kbit/s, BT 0.3; descrambling, rate-1/2 convolutional code, BCH/PCH/RCH channels): system and cell information and neighbours only, like the other trunked systems; only if an open specification gives the layout. M.
- [ ] ISM decoders known for false hits on EV1527-type remotes (Akhan-100F14, Smoke-GS558): off by default when RustSDR has them, or a stricter check. S.
- [ ] "What your own devices give away": for devices the user marks as their own (tyre sensors, remotes, alarm sensors), how often each fixed ID is heard and at which hours, so they see what a neighbour's receiver could log. S.

### From airframes-mcp (MIT) and Airframes' ACARS decoder (MIT)
Read: github.com/IanWesterGitHub/airframes-mcp (README, file list); its decoder is airframesio/acars-decoder-typescript (MIT). Code may be ported and listed in THIRD_PARTY.md when it is.
- [ ] Positions from ACARS message text (today a shortcut in `plugins/channels/acars/src/lib.rs`): ARINC `POS`, `POSA1`, KLM-style `POS`, label 16, `FST01`, CPDLC/ADS-C logons, labels 83 and 1L, with temperature and wind where ARINC reports carry them; only layouts checked against real traffic; a flight track from them on the Map. M.
- [ ] ACARS, VDL2 and HFDL housekeeping: copies of one message heard by several of the user's stations merged ("heard by"), link-level labels (`_d`, `Q0`, `SQ`) hidden unless asked, and whole-word alert keywords (emergency, medical, diversion, fire or smoke, security, severe weather) to notices and MQTT. S.
- [ ] MCP tools over RustSDR's own decodes (`crates/sdr-mcp`): find an aircraft by registration or ICAO address, a flight by number in any form (old ACARS prefixes too), recent messages with label and text filters, a flight's track, flights near a point, a station summary (totals, unique aircraft, messages per hour, labels, farthest). Airframes.io itself only on request with the user's key. S–M.

### From the Inmarsat-C signal meter (sigint-systems.de; free, closed)
- [ ] Pointing aid for any carrier: a needle with peak hold, a tone whose pitch follows the level (point by ear), a ±25 kHz mini spectrum, azimuth and elevation of each satellite from the user's location with an arrow on the Map and an elevation sketch; presets for Inmarsat-C (1537.100 MHz IOR/Alphasat 25° E, 1541.450 MHz AOR-E 54° W and POR 143.5° E, 1537.700 MHz AOR-W 98° W; about 8 dB decodes well), and the weather and L-band satellites. Opens from the STD-C card. S.

### From ATSC 1.0 TV RTL-SDR (GPL-3.0)
Read: github.com/compuristicit/atsc-1.0-tv-rtl-sdr (README).
- [ ] ATSC 1.0 (8VSB, 6 MHz) beside DVB-T: full rate on a HackRF, Airspy or SDRplay; on an RTL-SDR at 3.2 MS/s with the parts of the channel that do not fit folded back onto the rest and sorted out by the equaliser (about 10 dB worse than a TV tuner, so strong stations only), on the GPU through wgpu; every sub-channel, captions, a transport-stream and per-program recording, and a tuning pass that finds channels and the best gain for each. Nothing written to the dongle. L.

### From the Dragon Labs CR-8 host driver (LGPL-3.0)
Read: github.com/dragonlabsltd/cr8-host-preview (README).
- [ ] CR-8 coherent 8-channel receiver as a source: its host library (libusb, libvolk; LGPL-3.0) loaded at run time, channels enabled one by one, tuning, gains and the clock source; feeds `plugins/devices/coherent` (direction finding, passive radar) and the multichannel calibration item above. M.

### From Wavescribe (Apache-2.0)
Read: wavescribe.org (home, privacy, offline radio) and github.com/Kaspler/wavescribe (README); code may be ported and listed in THIRD_PARTY.md when it is. RustSDR transcribes already (`crates/sdr-app/src/ui/transcribe.rs`).
- [ ] Several stations transcribed at once, one per receiver in a capture and across receivers, each line with station and time, songs skipped; any line plays again from its moment. M.
- [ ] Translation of each line into the reader's language with a local model, the original a click away. M.
- [ ] Alerts on transcripts: keyword rules and rules in plain language judged by the local model ("roads closed"), to notices, spoken alerts, ntfy, a webhook, MQTT and a Meshtastic message; ask a question and get an answer citing station and time; a summary of what was said while away. M.
- [ ] A read-only page for other devices on the home network to read and listen along; MCP tools to search transcripts, ask, summarise and wait for an alert. S.

### From BlueWatch (MIT)
Read: github.com/PolarPatch/BlueWatch (README); started from bluehood (MIT). Code may be ported and listed in THIRD_PARTY.md when it is. RustSDR has the Bluetooth radar and device list with hashed keys.
- [ ] Triage: devices sorted into the user's own nested categories (drag and drop), known ones filtered out so a new device stands out at once; arrive and depart events per device; sticky alerts for chosen device types that stay until dismissed and come back when the device returns; a watch list. S–M.
- [ ] Hourly rollups so the statistics stay fast with thousands of devices; old observations written to one CSV file per day and removed (off by default). S.
- [ ] The user's own devices recognised through their identity-resolving keys (entered by the user, like the own-keys rule for decryption), so phones with random addresses stay one device. S.
- [ ] Home-network devices found through mDNS beside the Bluetooth ones; zones for several receivers (nodes, ESP32 listeners) around a property with "coming in" alerts; other places with their own RustSDR shown on the main one. M.

### From webrtlsdr (Apache-2.0)
- [ ] Compare RustSDR's WebUSB RTL-SDR driver with webrtlsdr (github.com/jtarrio/webrtlsdr; R820/R828/R860 tuners, the driver under radio.ea1iti.es and RAQIA): retune speed, buffered samples dropped at retune, tuner register setup; take what is better and list it in THIRD_PARTY.md. S.

### From Meridian TDoA (GPL-3.0, Rust)
Read: github.com/s1lviu/meridian-tdoa (README); Rust code may be ported and listed in THIRD_PARTY.md when it is.
- [ ] TDoA from public KiwiSDRs with GPS-timed samples, respecting each operator's access policy and a per-receiver time budget: FT8 arrival measured by correlating the waveform regenerated from the decoded message, DCF77 by its phase code; at least four receivers for a unique fix with a 95 % region, ambiguous fixes shown as regions A, B, …, "heard without a region" otherwise; fixes checked afterwards against grid squares and known transmitters (DCF77: median 10.5 km over 32 fixes). Feeds 🎯 Position (`crates/sdr-position`). M–L.

### From FART over LinHT (M17 Project, GPL-3.0)
Read: the M17 Project's posts on TCP/IP over the air with LinHT and on FART's release (site text CC BY-NC 4.0); github.com/M17-Project/FART (README licence table, REUSE.toml, `docs/getting-started/chapters/21-profiles.tex`): code GPL-3.0-or-later, its LinHT kernel module GPL-2.0-only (not to be taken), documentation CC BY 4.0 (with the credit line its README gives and a link), Monocypher BSD-2-Clause or CC0; every file carries an SPDX line. github.com/M17-Project/LinHT-utils: GPL-3.0-or-later, `linht-m17/m17sig.c/.h` MIT. Code may be ported and listed in THIRD_PARTY.md when it is.
- [ ] FART monitor, receive only: 15 profiles in three classes (1–6 in 25 kHz at 20.8 kBd: GMSK, QPSK, 16-, 64- and 256-QAM, 20.8–167 kbit/s raw; 7–13 in 110 kHz at 100 kBd, 200–800 kbit/s; 14–15 experimental in 350 kHz at 333.3 kBd), the 5G NR LDPC code, retransmissions Chase-combined; HELLO (callsign at start and every 10 s), LEAVE, BEACON and JOIN frames, control frames' Ed25519 signatures checked; peers and hotspots listed. Frame layouts from its code and getting-started guide while there is no specification. M.
- [ ] M17 stream signatures (M17 specification 2.1.0, "Digital Signatures"; LinHT-utils' MIT `m17sig`): H = SHA-256("M17-SIG-v2" ‖ each frame number (16 bit) and 16-byte payload ‖ the authentication frame 0x7FFB with signer, destination and a timestamp in seconds since the start of 2020), signature frames 0x7FFC–0x7FFE and 0xFFFF not hashed; ECDSA over secp256r1, r ‖ s; RustSDR's M17 voice shows "signed by X, valid" or "invalid" with public keys the user adds. S.
- [ ] SX1255 HAT on a Raspberry Pi as a receive source for the node. S–M.

### From PhoneInfoga (GPL-3.0) and NetMonster (closed)
- [ ] Phone numbers in decoded text (pager, SMS over trunked radio, ACARS): recognised and shown in national and E.164 form with country and line type, offline; on request per number, PhoneInfoga-style checks: carrier and line type with the user's own number-verification key, OVH's VoIP ranges, and search links generated for the user to open (not fetched). S.
- [ ] Cell map from RustSDR's own cell scans (NetMonster-like): cells by PCI, ARFCN and cell ID with levels, tower positions estimated from measurements at several places (nodes, a moving receiver), and cell lists imported and exported (CSV; NetMonster's `.ntm` if its format is published). M.
