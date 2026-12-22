# TODO

What is missing or still required, by theme. Design decisions and history are in KNOWLEDGE.md (§ Design decisions and history); what other apps have is in § Parity with other apps. A source app in brackets, e.g. (SDR++, gqrx), means that app has the feature. Delete an item when it is merged; git history keeps it.

Legend: 📡 needs hardware · ⏸ later, by choice

Done so far: the receiver, the decoders, sweeps and the Monitor, MCP, the web receiver and the browser build are built and tested on the demo radio; README.md lists what works.

## 1. Hardware checks 📡

### Hardware tests (`#[ignore]`)
Run with the radio plugged in: `cargo test --release -p <crate> -- --ignored --nocapture`.
- [ ] Mini SDR (MSi2500): `sdr-dev-msi2500` `live_dongle_streams`.
- [ ] RTL-SDR and Mini SDR together: `sdr-app --test end_to_end` `live_two_devices_at_once`.
- [ ] Any SoapySDR radio (libSoapySDR and its module installed): `sdr-dev-soapy` `live_radio_streams`.
- [ ] A packets recording: `PACKETS_CU8=<file> cargo test -p sdr-ch-packets -- --ignored recording`.
- [ ] No radio, but a key: `sdr-ai` `live_claude` (`ANTHROPIC_API_KEY`).
- [ ] Screenshots in `ui_render` (`RUSTSDR_SHOTS=<dir>`), looked at by eye.

### Untested on real hardware
- [ ] RTL-SDR bias tee switched off at open and on close.
- [ ] RTL-SDR `direct_sampling` 0 refused when the tuner is unknown.
- [ ] Z-Wave's second channel follows the receiver.
- [ ] Spur-comb and tuning-step rules in `crates/sdr-session/src/relate.rs`: tuned on one real RTL-SDR sweep only.
- [ ] The Mini SDR drops off USB behind hubs: seen once, 6.6 s into an 8 MS/s FM capture behind two hubs (request failed with 0xe00002d8; a monitor's USB audio on the same hub dropped too; back only after a replug). Does the hub reset under load? Try a powered hub.
- [ ] Unexplained pairs in a room sweep, 2.16 MHz apart: 41.906/44.066 MHz and 51.569/53.725 MHz.
- [ ] RTL-SDR spec open questions on the dongle: PLL lock, register 0x05 bit 7.
- [ ] RTL-SDR Blog V4.
- [ ] The 📶 Monitor on the TETRA uplink (swept on an RTL-SDR, live on a Mini SDR). An RTL-SDR reads a real cell's system information (country, network, location area, carrier).
- [ ] One-radio echo test on a strong FM station; passive radar with GSM on a real mast.
- [ ] Room sweep + Save/Compare with a 433 MHz remote; typed digits and the mode menu.
- [ ] TEMPEST: Sweep › This computer on real hardware.
- [ ] AI with a real key: "✨ Ask the AI to decode this" on a 433 MHz row, a sweep row and the whole sweep.
- [ ] Browser build with WebUSB in Chrome on real radios; the web receiver on a real phone.
- [ ] SoapySDR bridge on a real radio.
- [ ] A hardware smoke test per release, per OS and in Chrome: HackRF and RTL-SDR play FM broadcast; the waterfall keeps up at 20 MS/s (HackRF) and 2.4 MS/s on the web.

### Decoders on air
- [ ] M17 voice against a real capture (levels, frame order).
- [ ] P25 Phase 2 on a real system; NXDN control channel on a real site.
- [ ] A trunked DMR/P25/NXDN system: call following and LRRP; Cap+/Con+/XPT and LRRP token layouts are `shortcut: [U]`.
- [ ] Real off-air digital voice: DMR, dPMR, NXDN, P25, YSF, D-Star and M17.
- [ ] DAB programme guide (SPI/EPG) on a real station (ensemble, DAB+ audio, text and slideshow decode on air); the DVB-T programme list on a real DVB-T multiplex (Denmark sends only DVB-T2, which the finder recognises).
- [ ] DVB-T finder on a weak multiplex (about 0 dB SNR): the mode flips between 8k, 16k and 32k from pass to pass, and twice it called a DVB-T2 multiplex DVB-T (8k, 1/16). Report only what most passes agree on.
- [ ] ACARS, VDL2 and AIS on air: the test antenna heard no bursts at 131–162 MHz (2 minutes at 136.975 MHz).
- [ ] FC2580 sticks have no gain control and clip 2–6 % of samples near strong stations; try the RTL2832's own IF AGC.
- [ ] ISM: a 433 MHz burst decoded as `alecto_v3` with 0.0 °C and 0 % (pulses 400 µs, gaps 2000/4000 µs, sync 7850 µs): probably another sensor.
- [ ] STD-C: one real capture end to end.
- [ ] TPMS on a real car: FSK polarity per radio, the Kia check, SMD3MA4/NIS315G3 pressure scale, 315 MHz tuning.
- [ ] GNSS (GPS, Galileo, GLONASS) with an active L-band antenna; DRM on an HF path.
- [ ] GPS, Galileo, GLONASS: confirm the navigation-message decoders on a real capture (first fix, week, time); for Galileo, after *Download the Galileo codes* in the GPS tab.
- [ ] Remote ID with a real drone or a test app; the Wi-Fi beacon vendor type 0x0D needs F3411 or a real capture.
- [ ] The two unknown FSK groups at 868 MHz (~79 and ~50 kbit/s): a ~60 s IQ recording at 868.3 MHz.
- [ ] VOR reads 21–23° low on the martinber recordings (their audio chain or ours?); ILS has not been tried on air.
- [ ] HFDL finds 25 bursts where dumphfdl finds 37 frames on the same sigidwiki recording; Inmarsat aero on a real 1545 MHz signal (the band list is unverified).
- [ ] Inmarsat aero: JAERO's 1200 bit/s C-band T-channel burst samples (xng `1200bps_burst*.i16`) decode nothing, as only the continuous P channel is read; on JAERO's 600 bit/s sample xng also finds a message from HL8217 that we miss (we read the one from B-16333).
- [ ] PSK31/63/125 on a real HF signal (the test samples look synthetic).
- [ ] MPT1327 on a real site: auto mode can take other FFSK for MPT1327, and trunk following can tune to an analog voice channel.
- [ ] Cubesats: 2 of the 11 satellite recordings do not decode.
- [ ] Burst decoders (BLE, LoRa, DECT) with a slow hardware AGC: do bursts get lost? (ADS-B lost all of them on an R820T's own AGC and now starts at the top gain; ISM, Z-Wave and wM-Bus decode on it.)
- [ ] The mesh frequencies in Decryption keys › How to add a key (Meshtastic 869.525/433.875/906.875 MHz, MeshCore 869.618/910.525 MHz) on a real mesh.

### Needs hardware we don't have
- [ ] HackRF One: first real run of the driver; FPV video on a real transmitter, throughput at 14–20 MS/s in release; DECT (1880–1900 MHz); 2.4 GHz protocols; Remote ID over Bluetooth coded PHY; DJI DroneID (opt-in); DVB-S/S2 (DATV on QO-100, needs an LNB and a 13–18 V bias-T).
- [ ] KrakenSDR or two clock-shared RTL-SDRs: direction finding (Bartlett, MUSIC, bearings on the map); real coherence; which tuner switches the noise source; passive radar on real aircraft against ADS-B; sync accuracy, resync interval and USB hub limits (`rustsdr test --coherent`); resync after USB overflows; interferometer and beam steering, MIMO device sets (SDRangel); pseudo-Doppler DF with a switched antenna board; a tool to write dongle serials to the EEPROM.
- [ ] Linux with a monitor-mode Wi-Fi dongle: the Wi-Fi sensor on the Pi node; a BLE 5 dongle for Coded PHY Remote ID.
- [ ] A dish and LNA: GOES HRIT / GK-2A LRIT (~1694 MHz), MetOp AHRPT (~1701 MHz), NOAA HRPT.

## 2. Decoders

- [ ] Work through [docs/open-source-survey.md](docs/open-source-survey.md) § What to do first: every decoder still unchecked on a real recording gets one from the survey's list.
- [ ] Missing decoders from the survey: LTE MIB (the cell search already gives the PCI), COSPAS-SARSAT second-generation beacons (DSSS OQPSK; dec406 and SarsatSDR have test frames and recordings), RDS TMC traffic messages (redsea; the location tables are third-party data, download only).
- [ ] RDS: check the Nigeria country entry against the standard's table (it was written from memory).
- [ ] DVB-T2 (Denmark uses T2; SDRangel): needs ETSI EN 302 755 first. Watching DVB-T in the app needs a licence-compatible video decoder (openh264 for H.264).
- [ ] DRM: xHE-AAC/USAC services are detected, not played. libxaac (Apache-2.0) decodes USAC; it needs the SDC type 9 configuration turned into an AudioSpecificConfig and the xHE-AAC super frame parsed (ES 201 980 §5.3.2). The FM Gold recording in docs/specs/drm.md §8 can test it.
- [ ] DAB slideshow in its own packet-mode sub-channel; future trigger times.
- [ ] LRPT loses frames to carrier/timing slips while the loops settle: 11 of the 20 frames in a 2.4 s Meteor-M N2-4 cut (a narrower timing loop got all 20 there but broke the short synthetic tests). The 80k interleaved mode is checked only on synthetic soft bits; it needs a real recording.
- [ ] Protocol catalogue: KNX-RF/EnOcean, Sigfox, DECT NR+, Matter-over-Thread presence, a Wi-Fi beacon list from the SDR (only if worth it); Z-Wave Long Range (headers), wM-Bus N mode (169 MHz); BLE 2M/coded PHY, Zigbee 868/915 BPSK (SDRangel), a Zigbee network map; LTE MIB/SIB and an LTE band scan; GNSS BeiDou B1I.
- [ ] Horus Binary v1/v2/v3 balloon telemetry (4FSK 100 baud, Golay FEC; v3 is ASN.1 unaligned PER) in the sonde decoder, with the payload on the map.
- [ ] Iridium Ring Alert bursts (1626 MHz): satellite ID, beam and the beam's position on the map; works on an RTL-SDR with an L-band antenna.
- [ ] Two-tone sequential paging (Motorola Quick Call II, Plectron fire pagers): tone A then tone B, matched to the standard tone tables, in the tones decoder.
- [ ] Cell scans beyond GSM and LTE: UMTS (primary/secondary sync, CPICH scrambling code per UARFCN) and 5G NR (SSB PSS/SSS on the GSCN raster, giving the PCI), in the cell scan.
- [ ] Radiosondes: RS92 position (GPS pseudorange solver); radiosonde charts (SDRangel).
- [ ] QPSK31/63 and PSKR (fldigi), FreeDV (SDRangel), UAT (SDRangel, OpenWebRX+), HFDL on several frequencies at once (dumphfdl), aviation SELCAL, Angel61 voice, end-of-train, GSC paging (SDRangel), radio clocks DCF77/MSF/TDF/WWVB (SDRangel), Falcon 9 telemetry and RyFi (SDR++), EDACS and ProVoice voice and per-call WAV files (dsd-fme), JT65/JT9/FST4/Q65/MSK144 and selective SITOR-B (OpenWebRX+).
- [ ] Cubesats: telemetry values per satellite (SatNOGS Kaitai layouts, downloaded on request only); BPSK, AO-40 FEC, CCSDS and the other gr-satellites families; AX100 Reed-Solomon mode, AX100 with the convolutional code, GOMspace U482C (4800 Bd AFSK); Doppler from the satellite tracker inside the decoder.
- [ ] APRS 9600 baud (the cubesat decoder's G3RUH receiver) in the APRS decoder (SDRangel); telemetry scaling on LoRa APRS too; optional APRS-IS upload as an iGate, off by default.
- [ ] Constellations for M17 and the other digital decoders (SDR++); Meteor LRPT soft-symbol output (SDR++).
- [ ] NOAA HRPT (SDR++); GOES HRIT and MetOp AHRPT; LRPT/APT map overlay (SDRangel); DJI DroneID (opt-in, SDRangel); DVB-S/S2 (DATV), DVB-S2X and HbbTV (SDRangel); SECAM in the ATV encoder.
- [ ] STD-C area positions on the map (lat/lon packing unverified).
- [ ] ISM: field decoding for the identify-only families (needs captures; list in KNOWLEDGE.md § ISM devices); X2D and other 868 MHz devices; per-model BLE sensor values (BTHome, Xiaomi/ATC, Govee, RuuviTag); CC2500 links.
- [ ] nRF24L01+ links (2.4 GHz, receive only): an Enhanced ShockBurst receiver at 250 kbit/s, 1 and 2 Mbit/s GFSK. Preamble 0xAA or 0x55 (set by the address's first bit); the 3–5-byte address is unknown, so each width is tried against the CRC; 9-bit packet control field (6-bit length, 2-bit PID, no-ack flag); 0–32-byte payload; CRC-16 (0x1021) or CRC-8. Also the older ShockBurst with a fixed length the user sets. A scan of 2400–2525 MHz in 1 MHz steps that lists the busy channels. The address identifies a device like a MAC, so it is shown only as a salted hash; payloads are shown as their length only, except open sensor formats decoded to values (MySensors); wireless keyboards and mice are named by kind only, their payload never shown or kept. Needs a HackRF, or an RTL-SDR behind a 2.4 GHz downconverter (the LNB offset), at 8 MS/s for 2 Mbit/s.
- [ ] Bluetooth sensors with a key the user enters per device (like wM-Bus): Xiaomi MiBeacon v4/v5 (AES-CCM bind key; LYWSD03MMC and others in encrypted mode), BTHome v2 encrypted (AES-CCM; Shelly BLU Button, Door/Window, H&T and Motion in encrypted mode), Victron instant readout (AES-CTR with the device key, then the battery monitor, solar charger, Blue Smart charger, Orion TR/XS and BatteryProtect records). Without a key they stay model + "encrypted". Also the BlueCharm KSensor beacon (temperature, acceleration, battery).
- [ ] ISM not decoded or identified yet: HT12E/MC145026 encoders, Chuango, DPM, Legrand CAD, Arlec RC10, Brel light switch, Mertik fireplace, Falmec hoods, BFT gate; blinds Faher DC305/DC307, Rohrmotor24, Romotec, Abalon BE301, Lanboo, Yooda, Kaku ASUN650, Intertechno CMR/ITL.
- [ ] ISM sensors: OWL energy monitors, Alecto V4, Auriol V2 and the Auriol models not yet decoded (4-LD5661 and older), TFA 30.3222.02, Imagintronix/Opus soil sensors (and the Imagintronix sum variant of Alecto V3), meat thermometers, Atech-WS308, Unitec W186-F, Rainpoint rain, Tellstick T/H, DIY sensor nodes; Fine Offset WH25/WH51, the Bresser air-quality messages and Oregon v1.
- [ ] ISM alarms and doorbells: smoke alarms (KD101, Flamingo FA20RF/FA21RF, Diamant, Chacon 34126, Nexa 101LC, Alecto SA30/SA33, RM174RF), doorbells (SelectPlus, Byron, Deltronic, RL-02, Kaku ACDB 6500BC, Heidemann HX, Elro DB270, Nexa LML-710, Plieger York, SilverCrest Z31370-TX, Friedland EVO/D515, Medion, Envivo, Synapse, Forrinx, IDK CAR-200, ELEC EDB-40), PIR/door/window sensors (Atlantic/Meiantech, Ajax Chub Varel, Aritech, Friedland DC4/DC44/DC55, Starlux, Lobeco NX-450N, ELMES, Sigmatek, Evology, Konig, YW security, Broadlink S1C, Kerui D025/D026).
- [ ] ISM 868 MHz: the X2D family (Tybox, Calybox, Deltia, TYXIA, X2D alarm/motion/smoke/shutter), Atlantic/Focus MD-210R, Hörmann remotes, Visonic 868, Smanos, Woonveilig, Egardia, Danfoss TP4000, Vaillant VRT 340f, CalorMatic 340f, WS3900; heating thermostats (British Gas RC Plus, Drayton Digistat +2RF, Worcester Bosch DT10RF, Hager, Smartwares SH5-TDR-A).
- [ ] ISM 2.4 GHz: MiLight/LimitlessLED, MySensors, NRF DIY sensor nodes, Philips Living Colors gen 1, Ikea Ansluta.
- [ ] Gate, garage and doorbell remotes not decoded yet (433/868 MHz; rolling ones show the fixed serial and button only, never the hopping part): CAME 12/24-bit, CAME Atomo and TWEE, Nice FLO and FLOR-S, FAAC SLH, Linear and Linear Delta-3, Chamberlain 7/8/9-bit codes, Security+ 1.0 and 2.0, Hörmann HSM and BiSecur (by name only: encrypted), Marantec and Marantec24, BETT, Clemsa, Doitrand, GangQi, Gate-TX, Holtek HT12E/HT12x, Intertechno V3, Legrand, Magellan alarm sensors, Mastercode, Nero Radio and Sketch, Phoenix V2, Power Smart, SMC5326, Superrollo, Kinggates Stylo 4K, StarLine (by name only), Somfy Keytis and Telis, Honeywell WDB doorbells, and restaurant/coaster pagers (receive only). Weather: Acurite 986 fridge/freezer thermometer, Wendox W6726.
- [ ] ISM building blocks: Manchester for OOK pulse trains (FA500, Koppla, TRC02, X2D; the weather slicers in `weather.rs` can be reused), parity + XOR checksums (Powerfix), CRC-16 (2.4 GHz links), unit helpers (°F, wind direction, BCD).
- [ ] ISM tools: a decoded-packet trace, a compact raw-pulse text format, forcing a family when auto-detection is wrong, an adjustable RSSI threshold, pulse-list input for the identify tool, a regression corpus of real captures, a quarter-wave antenna note in the ISM help.
- [ ] Shared Scan engine for the rest: FM/RDS station list; FPV/ATV channel tables (its scan batches results in `Done`, reshape first); digital voice scan list, survey and RadioID repeaters; pager bands; ACARS all European channels at once; ISM/Z-Wave/wM-Bus/LoRa sub-bands and EU868 channels; BLE 37–39 and Zigbee 11–26 (HackRF); HF band hopping for FT8/WSPR/JS8/RTTY/SSTV/NAVTEX/DSC; weather satellites: "next passes" and automatic start.

## 3. App

- [ ] Sweep and Monitor overviews: "Hide as known", pinning, and filters (min dB, continuous/bursty, only new).
- [ ] MQTT to Home Assistant, a setting that is off by default: broker address, user, password (kept with the other secrets), topic prefix, and "Send detected devices". Every device whose readings are decoded (433/868 MHz, Bluetooth sensors, meters) becomes a Home Assistant device by MQTT discovery: a retained `homeassistant/<component>/<unique_id>/config` with name, unique ID, state topic, device class and unit (from a table of RustSDR value keys: `temperature_c` → temperature °C, `humidity` → humidity %, `battery_pct`, `power_w`, `rain_mm`, …), state class (left out for enum values, which list their options instead), value template, `expire_after` so a silent sensor turns unavailable, and a device block (identifiers, name, manufacturer, model, `via_device` = this RustSDR station). The station is a device too, online/offline through the MQTT last will. Readings go to `<prefix>/<protocol>/<channel>/<id>` as JSON. Remotes, doorbells and buttons become device triggers, not sensors. New devices are announced only in a discovery window (30 minutes after switching on, renewable) so a neighbour's sensors do not flood Home Assistant; an allow and deny list per device; "Forget" publishes an empty retained config to remove it. A battery change gives many sensors a new ID: offer to re-link by model and channel. Bluetooth sensors are keyed by a stable salted hash, never a MAC; trackers, phones, the presence counter and anything that identifies a person are never sent. Client: rumqttc (MIT/Apache-2.0).
- [ ] Signal level meter and fox hunt: a large meter with peak hold and an audio tone whose pitch follows the level, for finding a transmitter with a directional antenna; a bug-detector mode that steps through a list of bands (GSM, LTE, ISM, 2.4 GHz) and beeps above a per-band level.
- [ ] Where-heard map: the station's position (GPS or typed) stored with each decoded fixed station (cells, repeaters, beacons, weather sensors, meters) and drawn as strongest-heard points; never phones, trackers or anything that follows a person.
- [ ] TEMPEST "Try them all": run the test on each suggested frequency in turn; needs a queue in the emissions test runner that waits for each retune to settle.
- [ ] Trunk following runs only for the front radio tab.
- [ ] Conversation hunter: one radio sweeps a wide span and logs bursts above the noise floor; a second radio (or a receiver on the same one) jumps to each active frequency and stays while the squelch is open. Constant carriers ignored. Activity list, lockouts.
- [ ] Activity monitor: "busier than usual" trends, the week grid, 1 s rows on disk (planned: 1 s 7 days, 1 min 90 days, 1 h for ever); a gap before a transmission ends; a busiest list; webhook and desktop notifications; short IQ/audio snippets of new activity with click-to-listen; a zoomable 1 s timeline; Parquet export; a second radio sweeping while the first listens.
- [ ] Passive radar: GMSK demod-and-remodulate for a cleaner GSM reference with two receivers.
- [ ] Space weather: no MUF/E-skip (no documented SWPC JSON feed).
- [ ] Licence registers: US import peaks ~1 GB (in-memory sort); hover shows on the spectrum, not yet on the selected receiver.
- [ ] Spectrum (SDR++, gqrx, SDRangel): min hold, FFT window, overlap and averaging modes, colour maps, FPS cap, peak-hold speed, Fill/Histogram modes and trace styles, dBm/dBV and linear scale, separate plot and waterfall dB ranges, zoom on power and time axes, zoom buttons, grid intensity, band-plan overlay (SDR++ has 22 regional plans), saved channels drawn with tags and colours, peak markers, measurements (channel power, SNR, occupied bandwidth, ACP, THD, SINAD, SFDR, mask test), spectrum calibration, a status line with RBW and cursor power, phosphor display, 3D spectrogram, spectrum memories, export as CSV or image.
- [ ] Waterfall (gqrx, SDR++, SDRangel): timestamps and time span, Avg/Sync modes, save as image, clear, show/hide, placement.
- [ ] Receiver (gqrx, SDR++, SDRangel): filter shapes and asymmetric cut, SSB filter bank, RIT, binaural and flip, NB2, WFM OIRT stereo, stereo blend and retuning to an RDS alternative frequency, noise reduction for NFM/WFM, squelch gate and delta squelch, CTCSS notch, audio high-pass, AM boxcar filter, receive profiles, audio FFT/waterfall, AFC, demod scope and audio analyser, "no limits" tuning, an off switch per receiver, an RNNoise-style denoiser.
- [ ] Recording (SDR++, gqrx, SDRangel): per-VFO sound files, skip silence, a level meter, choice of folder, record only while the squelch is open, recordings on a schedule, −6 dB headroom, SigMF IQ, `.sdriq`, playback seek/loop, WAV playback through the audio panel.
- [ ] Window (SDR++, gqrx, SDRangel): fullscreen (F11), light and other themes, a manual high-DPI scale, editable VFO colours, gqrx-style hotkeys and configurable key bindings, named configurations, feature presets, a saved panel layout and tiled workspaces, a reorderable side panel, scroll to tune, a release update check.
- [ ] Map and space (SDRangel): rotator control (GS-232/SPID/rotctld), star tracker, sky map, radio astronomy and noise figure, SID chart, aircraft/airport databases, weather and OpenSky, ACARS merged into the aircraft list, 3D globe, heat maps, imagery. Map overlays: repeaters, EiBi, other web SDRs (OpenWebRX+).
- [ ] DX cluster spots on the spectrum; offset and SNR tooltips; a dropped-frame indicator (gqrx, SDR++).
- [ ] Skimmers (CW, RTTY); chat and callsign lookup; PSKReporter/WSPRnet upload (OpenWebRX+).
- [ ] Transcription: CUDA/Vulkan builds of Whisper.
- [ ] UX leftovers: queue a preset when no VFO exists; drawn icons instead of emoji; "Channels" → "Presets" naming, also in the CLI; CLI help text; the same meter scale and units on desktop and web; file/audio clock-drift correction.
- [ ] Antenna tab ideas: Yagi, discone, QFH, a dish calculator (SDRangel), SWR/bandwidth estimate.
- [ ] Digital FPV from a ground station (RTP video and MAVLink), only if wanted.
- [ ] SDRangel long tail: PER tester, IoT and VISA instrument control, LimeRFE, jog dial (ShuttleXpress), a large frequency display with TTS, pager message routing, a connections view; Discord presence (SDR++, low value).

### Signal workbench (what URH, inspectrum and SigDigger have; receive side only)
- [ ] Burst table for unknown 433/868 MHz transmissions: every message of a group as bits, hex or ASCII, lined up on the preamble or sync, with the bits that change between messages highlighted (what changes is the counter, the reading or the button).
- [ ] Decoding chain the user builds per group: NRZ-I, Manchester I/II, differential Manchester, invert, LSB first, bit repetition, cut before or after a pattern, substitution (PWM chip groups to bits), data whitening (CC1101 PN9 or a custom LFSR, after the sync).
- [ ] Fields: mark preamble, sync, length, address, sequence number and checksum by hand or found automatically; show each field as decimal, hex, BCD or text; keep the labels per device group.
- [ ] Checksum finder: try a group's frames against the common CRC-8/16/32, sum and XOR checks, then search polynomial, init and final XOR for an unknown CRC-8/16.
- [ ] Demodulation settings per burst, found automatically and editable: ASK/FSK/PSK, samples per symbol, slicing level, noise level, tolerance, 2 or 4 levels per symbol, the pause that splits messages.
- [ ] Recording viewer: open a recording of any size (memory-mapped), its whole spectrogram with zoom and pan, FFT size and colour range, a time scale, and SigMF annotations drawn on it.
- [ ] In the viewer, a channel dragged over a signal gives its amplitude, frequency, phase and I/Q traces and a slicer; cursors spanning N symbols give the period and symbol rate and copy the symbol values.
- [ ] Export from the viewer: the selected time span as raw IQ, the filtered channel, or the demodulated trace.
- [ ] More file types: SigMF (rate, frequency, data type and annotations from the .sigmf-meta), cs32, cf64, and real-only f32/s16/s8/u8.
- [ ] File playback with a position slider and jumps, not only looping.
- [ ] Capture on a level trigger: record a time window of one channel each time a burst starts, for the viewer and the burst table.
- [ ] Pulse files from a Flipper Zero (.sub RAW) and bit exports from URH as input to the 433/868 MHz decoders and the identify tool (decoding only; no export for replay).
- [ ] CLI: demodulate a file with given settings and print the bits or hex per message.
- Not planned: URH's generator, fuzzer, simulator and send, and signal editing meant for transmitting (receive-only).

### Flowgraph (design and order in docs/specs/flowgraph.md)
- [ ] SigDigger estimators and inspectors: FAC and nonlinear baud estimators, x²/x⁴/x⁸ and cyclostationary spectra (also in the analyser); "Inspect in flowgraph" with CMA equaliser and symbol recorder.
- [ ] Bits and FEC blocks: access-code correlator, descramblers, pack/unpack, differential decoding, Viterbi, Reed-Solomon, CRC-16/32, IL2P, Wpcr, Burst to PDU.
- [ ] .grc import: YAML reader, id mapping table, parameter expression evaluator, placeholder report.
- [ ] Files and time window: SigMF reader; "Run on marked signal" over IQ marked in the waterfall.
- [ ] Long tail: FFT channel filter and polyphase channelizer, impairment blocks, drift and power inspectors, generic OFDM, wavelets, socket/ZeroMQ outputs, a per-instance sample-rate hook in `sdr-plugin-api`; blocks with two inputs (the engine lines up their lengths).
- [ ] GNU Radio parity, engine: stream tags and message ports (a burst's start, a sync match or a PDU travels with the samples); variables with live controls (slider, choice, entry) that retune blocks while the graph runs; hierarchical blocks (a sub-graph saved as one block).
- [ ] GNU Radio parity, filters: a filter designer (windowed FIR and equiripple, with the taps and the response shown); band-pass, high-pass and band-reject; frequency-translating FIR; IIR and single-pole IIR; interpolating FIR.
- [ ] GNU Radio parity, analog and digital: PLL carrier tracking, CTCSS squelch, feed-forward AGC; generic constellation decoder (BPSK to 8PSK and 16QAM, soft bits); GMSK/MSK and CPM demodulators; PFB clock sync; header/payload demux; repack bits, chunks to symbols, symbol map.
- [ ] GNU Radio parity, stream tools: add, multiply, conjugate, delay, skip head, head, keep 1 in N, interleave and deinterleave, selector and valve, threshold and peak detector, sample-and-hold, integrate, complex to magnitude² / argument, float to complex, FFT and Goertzel blocks.
- [ ] GNU Radio parity, sources and sinks: a signal and a noise source to try a graph without a radio (they feed the graph, nothing is transmitted); file source and file sink (raw and WAV) inside a graph; a null sink; a time probe with a trigger (level, edge, tag) and several traces; a number probe.
- [ ] GNU Radio parity, LDPC and polar decoders, and a generic Viterbi/BCJR trellis decoder with a user-given trellis.
- [ ] A script block: a small user-written function on samples or bits (GNU Radio's embedded Python block), sandboxed, also in the browser.
- [ ] Every decoder as one block in the palette (they share the channel interface), so a filter, AGC or shift can go in front of a real decoder and one receiver can feed two.
- [ ] "Open as flowgraph" for the simple decoders (NFM/AM/SSB, AFSK/APRS, POCSAG/FFSK, RTTY, AIS, ADS-B, the 433 MHz OOK front end, NOAA APT): the DSP half as real blocks, the protocol half as one block; each with a test that decodes the same golden recording as the built-in decoder. APRS and the 433 MHz front end first.
- [ ] Probe points inside the large decoders (the constellation inside DMR and DVB-T, the eye inside AIS, DAB symbols before deinterleaving), shown like flowgraph probes.
- [ ] ⏸ Transmit blocks (modulators, encoders, radio sinks), only once transmit is opened, behind `sdr_core::tx::check`.

## 4. Devices and remote

- [ ] Remote listening: HTTPS and Opus audio; UDP audio in stereo and audio over TCP (SDR++, gqrx); one output device per VFO (SDR++).
- [ ] Web receiver: an aircraft map on the web page (needs a tile source the operator chooses).
- [ ] Move the tools that borrow the radio from a thread (DAB scan, DVB-T scan, band scan, DV scan, MCP jobs) to `RadioJob`s, as the FPV scan is, so they run in the browser too; `spawn_worker`, `Loan` and the thread borrower then go.
- [ ] Browser build: DSP in a Web Worker (it runs on the UI thread today); AI analysis via fetch().
- [ ] MCP: trunk following; drone/radar/DF need hardware.
- [ ] Network inputs: SpyServer, rsp_tcp, KiwiSDR and SDR++ Server clients, only with a public protocol description; raw IQ over TCP/UDP; sound card as IQ input; SigMF file input and a local loopback input/output (SDRangel); a UDP transport for nodes.
- [ ] IQ out (SDRangel, SDR++): IQ over UDP, a per-channel IQ sink with SigMF, a remote sink with FEC, per-channel rtl_tcp or WebSocket IQ.
- [ ] Input corrections (SDR++, gqrx, SDRangel): invert IQ, user decimation, IQ/DC correction and balance toggles, fractional PPM on every radio, offset tuning, baseband filter bandwidth, antenna choice, SDRplay IF mode and notch, Airspy HF+ AGC/attenuation/HF LNA, BladeRF bias tee.
- [ ] Native Airspy, Airspy HF+, SDRplay v3, Pluto, Lime and BladeRF drivers (today through SoapySDR). Not supported at all: FUNcube Pro/Pro+, Perseus, RFspace/NetSDR, Hermes Lite 2/HPSDR/Red Pitaya, Fobos, RFNM, Harogic, Aaronia Spectran, HydraSDR, DragonLabs, SDDC/RX888, KC SDR, XTRX, FreeSRP, UmTRX.
- [ ] rigctl: an allowlist if the server ever serves other hosts; a rigctl client that follows the rig's dial as its panadapter (SDR++).
- [ ] A REST API (SDRangel-style) with SwaggerUI docs, a reverse API and a scripting API; a WebSocket spectrum server; MCP tools that manage configurations.
- [ ] Pi node: setup file on the boot partition, logs in RAM, watchdog, A/B updates; a WebSocket transport for nodes; several listeners per radio; the Pi's own Bluetooth in the presence counter.
- [ ] Transmit on the HackRF, research only (TRANSMISSION.md; every path needs the transmit rules in KNOWLEDGE.md: explicit enable, per-segment power limit, SRD duty-cycle limit, timeout, ON AIR state): modulators (AM, NFM, WFM, SSB, file and test source first; SDRangel's long list after), PTT interlock, other TX outputs (SDRangel), JS8 and ATV transmit, transmitting as your own devices (never rolling-code replay).

## 5. JS8Call

- [ ] Check against real JS8Call: WAV round trip both ways, also at low SNR with added noise (spec open question 2).
- [ ] MULTI decode (all speeds at once); Ultra mode ("JS8 60"); OSD decoding and the 3.x/4.x decoder gains (coherent likelihood, SIC, soft combining, frequency tracker).
- [ ] Clock-drift tools.
- [ ] Composer: typeahead, saved messages and macro variables, repeating heartbeat and CQ, Tune carrier, composer pills, a reply button with three targets, `HW CPY?`, word suggestion, configurable end-of-transmission and missing-frame markers.
- [ ] Call activity table (grid, distance, azimuth, icons, heard graph, context menu) and a per-band activity DB; offset markers on the waterfall, QSY to centre; a UTC clock; a JS8 signal meter and attenuation fader; save RX periods as WAV; RX callsign blocklist.
- [ ] Groups (joining) and settable INFO/STATUS/CQ/HB/reply texts; allow/block lists; @ALLCALL opt-out; HB ACK rate limit and blacklist, intelligent HB ACK, HB paused in a QSO.
- [ ] Inbox: delete and management; `RETRIEVE MSG` push; waiting-message counts in MSGS?/HB/MSG replies; check Latin-1 letters.
- [ ] PTT by DTR/RTS or a command, a PTT test; CAT serial parameters; split (Rig / Fake It); TCI, DX Lab Commander and Ham Radio Deluxe back ends; QSY; 60 m and 160 m; sound card as receive input and a separate notification sound card; multiple instances and configurations; custom frequency descriptions; band hopping.
- [ ] ADIF log with DXCC (cty.dat) and Log QSO; notifications and sounds; an idle watchdog; APRS-IS/JS8NET; WSJT-X UDP output; N1MM/N3FJP log broadcast; open the log folder from the menu.
- [ ] PSKReporter.
- [ ] API on port 2242: the `*.SET_*`, `STATION.GET_INFO/STATUS`, `RX.GET_SELECTED_CALL`, `TX.GET_TEXT/SET_TEXT` and `INBOX.*` messages (the receive events and getters are done).
- [ ] JS8 60 (needs a spec pass).

## 6. Security research (own equipment only)

Receive-only; test only on equipment you own. This is not legal advice.
- [ ] TEMPEST: a wide-span waterfall that highlights emissions correlated with your own screen, keyboard or CPU activity.
- [ ] TEMPEST: screen-emanation view (TempestSDR-style: find your own monitor's pixel-clock harmonic, show the recovered frame); HackRF for the bandwidth.
- [ ] TEMPEST: a keyboard-emanation demo (~10–18 MHz, normalise, peak-detect, template-match, per arXiv 2509.00043) for a lab exercise on your own keyboard.
- [ ] TEMPEST guardrails: a notice that it is for your own equipment and defensive testing; no stored captures of others; never aimed at a named person's device.
- [ ] Protocol identifier: a fixed-code/rolling-code flag (two presses compared), RSSI-trigger capture on the ISM bands, feed it into the activity classifier.
- [ ] Identify (never decode) unencrypted counter-based car-alarm remotes (433 MHz OOK PWM, 1 = 3/4 mark, 0 = 1/4 mark of a 4-chip bit, about 41 bits, no preamble): name the burst only, never show or keep its random part or counters; needs one real capture for timings and bit order first.

## 7. Release and repository

- [ ] macOS signing and notarisation (builds ship unsigned; right-click › Open).
- [ ] Windows code signing (SmartScreen warning); Windows packaging not yet verified.
- [ ] Linux packages beyond the .deb: Snap/Flatpak.
- [ ] Dependency majors to upgrade later: see `cargo outdated`.
- [ ] Ports: Android (SDR++, SDRangel), BSD (SDR++).

## 8. Quality

- [ ] An overnight soak test: memory and CPU over a long Monitor and decoder run.
- [ ] Accessibility: try the app with a screen reader (VoiceOver, NVDA); the custom views are labelled.
- [ ] Golden tests on real recordings (`testdata/golden.sh`): ADS-B, FT8, cubesats, HFDL, aero, STD-C, VDL2, SARSAT, ISM, APT and APRS so far. Still open: DSC and DAB, the known gaps in testdata/README.md (VDL2 bursts that fade over the sync, second-generation SARSAT, URH's two-participant FSK capture); no open AIS or RDS recording found yet.
- [ ] ⏸ Secrets in the OS keychain: secrets.json is AES-encrypted with a built-in password, which only stops casual reading.

### Debt: `shortcut:` comments (163 in code)
Each names its limit and when to upgrade. `git grep -n "shortcut:" <path>`:
- [ ] `plugins/channels/dmr` (digital voice and trunking): 24, many `[U]` vendor layouts to check against real captures.
- [ ] `crates/sdr-app` (UI): 23.
- [ ] `plugins/channels/tetra`: 6 (ETSI clauses still to confirm).
- [ ] `crates/sdr-session`: 10.
- [ ] `plugins/channels/gnss`: 6.
- [ ] `plugins/channels/sonde` 4, `drm` 4, `ism` 7, `acars` 5.
- [ ] `crates/sdr-server` 5, `crates/sdr-dsp` 3, `crates/js8` 4, `crates/sdr-remoteid` 1, other crates 7.
- [ ] `plugins/channels/packets` 5, `dvbt` 3, `atv` 4, `cellscan` 3, `dab` 6, other channel plugins 15.
- [ ] Device plugins 9 (`rtlsdr` 3, `rtltcp` 2, `coherent` 2, `hackrf`, `node`); adapters 9 (`rig` 3, `licences` 2, …).

The ones users will notice most:
- [ ] Marking mixes on the UI thread up to ~0.3 s (`ui/mark.rs`); a thread on the desktop, and the Web Worker (§ 4) in the browser.
- [ ] `rustsdr remote` speaks http:// only (`sdr-server/src/remote.rs`).
- [ ] The browser build runs DSP and FT8/JS8/WSPR decoding on the UI thread (`sdr-app/src/engine.rs`).

## 9. Open questions

- [ ] Danish specifics the decoder pages left blank: which DAB blocks Danish ensembles use; which NAVTEX stations cover Danish waters; Danish DMR repeater frequencies; Danish pager networks; whether 2G GSM is still on air; Meshtastic/Z-Wave activity in Denmark.
- [ ] Repeater list country: default is Denmark; no offline country-from-location lookup yet. Add one?
- [ ] Artemis on macOS: set up a permanent `~/Artemis` copy, or leave it in a temp folder?
- [ ] Export back to DSD+ file formats (import only today)?
- [ ] Zigbee: decrypt with the user's own network key? Today only wM-Bus, Z-Wave and LoRa decrypt, each with a key the user entered.
