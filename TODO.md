# TODO

What is missing or still required, by theme. Design decisions and history are in KNOWLEDGE.md (§ Design decisions and history); what other apps have is in § Parity with other apps. A source app in brackets, e.g. (SDR++, gqrx), means that app has the feature. Delete an item when it is merged; git history keeps it.

Legend: 📡 needs hardware · ⏸ later, by choice

Done so far: the receiver, the decoders, sweeps and the Monitor, MCP, the web receiver and the browser build are built and tested on the demo radio; README.md lists what works.

## 1. Hardware checks 📡

### Hardware tests (`#[ignore]`)
Run with the radio plugged in: `cargo test --release -p <crate> -- --ignored --nocapture`.
- [ ] RTL-SDR: `sdr-dev-rtlsdr` `live_dongle_streams_without_drops`; `sdr-app --test end_to_end` `live_rtlsdr_receives_fm_broadcast` (FM antenna; `RUSTSDR_DRIVER=msi2500` or `hackrf` for another radio); `sdr-app --test ui_render` `live_rtlsdr`, `live_diagnose`.
- [ ] Mini SDR (MSi2500): `sdr-dev-msi2500` `live_dongle_streams`.
- [ ] RTL-SDR and Mini SDR together: `sdr-app --test end_to_end` `live_two_devices_at_once`.
- [ ] Any SoapySDR radio (libSoapySDR and its module installed): `sdr-dev-soapy` `live_radio_streams`.
- [ ] A packets recording: `PACKETS_CU8=<file> cargo test -p sdr-ch-packets -- --ignored recording`.
- [ ] No radio, but network or a key: `sdr-ai` `live_claude` (`ANTHROPIC_API_KEY`), licences `download_finland`, RadioID `real_download_and_update`, SigID `downloads_latest`, STT model download and `tiny_model_transcribes_speech`, space weather `live_feeds`, macOS Wi-Fi `real_scan`.
- [ ] Slow or timing only (no radio): FT8/JS8 `sensitivity`, demo `js8_frames`/`ft8_cqs`/`ft4_on_20m`/`glonass_satellites`/`realtime_at_2048k`, `realtime_budget_at_2_4_msps`, WFM `realtime_wfm_stereo_rds_at_2_4_msps`, ATV `bench_realtime`; screenshots in `ui_render` (`RUSTSDR_SHOTS=<dir>`).

### Untested on real hardware
- [ ] RTL-SDR bias tee switched off at open and on close.
- [ ] RTL-SDR `direct_sampling` 0 refused when the tuner is unknown.
- [ ] RTL-SDR crystal spur no longer taken for a stuck stick.
- [ ] A sweep past 1766 MHz keeps the part of the band the RTL-SDR reaches.
- [ ] Z-Wave's second channel follows the receiver.
- [ ] Spur-comb and tuning-step rules in `crates/sdr-session/src/relate.rs`: tuned on one real RTL-SDR sweep only.
- [ ] The Mini SDR drops off USB behind hubs: seen once, 6.6 s into an 8 MS/s FM capture behind two hubs (request failed with 0xe00002d8; a monitor's USB audio on the same hub dropped too; back only after a replug). Does the hub reset under load? Try a powered hub.
- [ ] Unexplained pairs in a room sweep, 2.16 MHz apart: 41.906/44.066 MHz and 51.569/53.725 MHz.
- [ ] RTL-SDR spec open questions on the dongle: PLL lock, LO below 27.66 MHz, register 0x05 bit 7.
- [ ] RTL-SDR Blog V4.
- [ ] TETRA nearby on a real radio; the 📶 Monitor on the TETRA uplink (swept on an RTL-SDR, live on a Mini SDR); TETRA decode on air (RTL-SDR enough, or a HackRF for wider captures?).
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
- [ ] DAB slideshow and programme guide (SPI/EPG) on a real station (MOT field layouts are [unverified]); first real DAB and DVB-T decode (Band III / UHF antenna).
- [ ] STD-C: one real capture end to end.
- [ ] TPMS on a real car: FSK polarity per radio, the Kia check, SMD3MA4/NIS315G3 pressure scale, 315 MHz tuning.
- [ ] GNSS (GPS, Galileo, GLONASS) with an active L-band antenna; DRM on an HF path.
- [ ] GPS, Galileo, GLONASS: confirm the navigation-message decoders on a real capture (first fix, week, time); for Galileo, after *Download the Galileo codes* in the GPS tab.
- [ ] ADS-B with a 1090 MHz antenna.
- [ ] Remote ID with a real drone or a test app; the Wi-Fi beacon vendor type 0x0D needs F3411 or a real capture.
- [ ] The two unknown FSK groups at 868 MHz (~79 and ~50 kbit/s): a ~60 s IQ recording at 868.3 MHz.
- [ ] VOR reads 21–23° low on the martinber recordings (their audio chain or ours?); ILS has not been tried on air.
- [ ] HFDL finds 25 bursts where dumphfdl finds 37 frames on the same sigidwiki recording; Inmarsat aero on a real 1545 MHz signal (the band list is unverified).
- [ ] PSK31/63/125 on a real HF signal (the test samples look synthetic).
- [ ] MPT1327 on a real site: auto mode can take other FFSK for MPT1327, and trunk following can tune to an analog voice channel.
- [ ] Cubesats: 2 of the 11 satellite recordings do not decode.
- [ ] Burst decoders (ISM, Z-Wave, wM-Bus, BLE, LoRa, DECT) with a slow hardware AGC: do bursts get lost?
- [ ] The mesh frequencies in Decryption keys › How to add a key (Meshtastic 869.525/433.875/906.875 MHz, MeshCore 869.618/910.525 MHz) on a real mesh.

### Needs hardware we don't have
- [ ] HackRF One: first real run of the driver; FPV video on a real transmitter, throughput at 14–20 MS/s in release; DECT (1880–1900 MHz); 2.4 GHz protocols; Remote ID over Bluetooth coded PHY; DJI DroneID (opt-in); DVB-S/S2 (DATV on QO-100, needs an LNB and a 13–18 V bias-T).
- [ ] KrakenSDR or two clock-shared RTL-SDRs: direction finding (Bartlett, MUSIC, bearings on the map); real coherence; which tuner switches the noise source; passive radar on real aircraft against ADS-B; sync accuracy, resync interval and USB hub limits (`rustsdr test --coherent`); resync after USB overflows; interferometer and beam steering, MIMO device sets (SDRangel); pseudo-Doppler DF with a switched antenna board; a tool to write dongle serials to the EEPROM.
- [ ] Linux with a monitor-mode Wi-Fi dongle: the Wi-Fi sensor on the Pi node; a BLE 5 dongle for Coded PHY Remote ID.
- [ ] A dish and LNA: GOES HRIT / GK-2A LRIT (~1694 MHz), MetOp AHRPT (~1701 MHz), NOAA HRPT.

## 2. Decoders

- [ ] Work through [docs/open-source-survey.md](docs/open-source-survey.md) § What to do first: every decoder still unchecked on a real recording gets one from the survey's list.
- [ ] Bring the survey up to date: mark the rows of § What to do first that are done (LoRa APRS, PSK31, HFDL, cubesats, COSPAS-SARSAT, ADS-B Comm-B, AIS types, FLEX, ISM weather sensors, RDS); note that DAB-Radio has real raw IQ recordings; redo the web searches that failed for APRS and Identify/analysis.
- [ ] Missing decoders from the survey: LTE cell info (PCI/MIB), COSPAS-SARSAT second-generation beacons (DSSS OQPSK; dec406 and SarsatSDR have test frames and recordings), RDS TMC traffic messages (redsea; the location tables are third-party data, download only).
- [ ] RDS: check the Nigeria country entry against the standard's table (it was written from memory).
- [ ] DMR text: reuse the DVB-T ISO 8859 character tables.
- [ ] Decoder start: BLE, Zigbee, DECT and GNSS can land on the radio's centre spike when it retunes; a high sample rate left by an earlier decoder (20 MS/s after ATV) still works but costs CPU, so restore a lower one; `min_rate` builds a plugin registry on every Start.
- [ ] YSF data and GPS frames.
- [ ] DMR confirmed data; DMR rate 1 data.
- [ ] DVB-T2 (Denmark uses T2; SDRangel): needs ETSI EN 302 755 first. Watching DVB-T in the app needs a licence-compatible video decoder (openh264 for H.264).
- [ ] DRM: xHE-AAC/USAC services are detected, not played. libxaac (Apache-2.0) decodes USAC; it needs the SDC type 9 configuration turned into an AudioSpecificConfig and the xHE-AAC super frame parsed (ES 201 980 §5.3.2). The FM Gold recording in docs/specs/drm.md §8 can test it.
- [ ] DRM: a strong steady tone in the band (an AM carrier beside the signal) spoils the mode detection, since it correlates at every lag; notch tones before the guard correlation. Dream's BBCWS648 and Dream_crash recordings (docs/specs/drm.md §8) show it.
- [ ] DAB slideshow in its own packet-mode sub-channel; future trigger times.
- [ ] LRPT uses one VCDU counter for all virtual channels.
- [ ] LRPT loses frames to carrier/timing slips while the loops settle: 11 of the 20 frames in a 2.4 s Meteor-M N2-4 cut (a narrower timing loop got all 20 there but broke the short synthetic tests). The 80k interleaved mode is checked only on synthetic soft bits; it needs a real recording.
- [ ] MeshCore hop labels share their numbering with node labels.
- [ ] Protocol catalogue: KNX-RF/EnOcean, Sigfox, NRF24, DECT NR+, Matter-over-Thread presence, a Wi-Fi beacon list from the SDR (only if worth it); Z-Wave Long Range (headers), wM-Bus N mode (169 MHz); BLE 2M/coded PHY, Zigbee 868/915 BPSK (SDRangel), a Zigbee network map; LTE MIB/SIB and an LTE band scan; GNSS BeiDou B1I.
- [ ] Radiosondes: RS92 position (GPS pseudorange solver); radiosonde charts (SDRangel).
- [ ] QPSK31/63 and PSKR (fldigi), FreeDV (SDRangel), UAT (SDRangel, OpenWebRX+), HFDL on several frequencies at once (dumphfdl), aviation SELCAL, Angel61 voice, end-of-train, GSC paging (SDRangel), radio clocks DCF77/MSF/TDF/WWVB (SDRangel), Falcon 9 telemetry and RyFi (SDR++), EDACS and ProVoice voice and per-call WAV files (dsd-fme), JT65/JT9/FST4/Q65/MSK144 and selective SITOR-B (OpenWebRX+).
- [ ] Cubesats: telemetry values per satellite (SatNOGS Kaitai layouts, downloaded on request only); BPSK, AO-40 FEC, CCSDS and the other gr-satellites families; AX100 Reed-Solomon mode, AX100 with the convolutional code, GOMspace U482C (4800 Bd AFSK); Doppler from the satellite tracker inside the decoder.
- [ ] APRS 9600 baud (the cubesat decoder's G3RUH receiver) in the APRS decoder (SDRangel); APRS weather and telemetry as values (SDRangel); optional APRS-IS upload as an iGate, off by default.
- [ ] AIS: NMEA forwarding to OpenCPN.
- [ ] Constellations for M17 and the other digital decoders (SDR++); Meteor LRPT soft-symbol output (SDR++).
- [ ] NOAA HRPT (SDR++); GOES HRIT and MetOp AHRPT; LRPT/APT map overlay (SDRangel); DJI DroneID (opt-in, SDRangel); DVB-S/S2 (DATV), DVB-S2X and HbbTV (SDRangel); SECAM in the ATV encoder.
- [ ] STD-C area positions on the map (lat/lon packing unverified).
- [ ] ISM: field decoding for the identify-only families (needs captures; list in KNOWLEDGE.md § ISM devices); X2D and other 868 MHz devices; per-model BLE sensor values (BTHome, Xiaomi/ATC, Govee, RuuviTag); NRF24/CC2500 links; a log file for ISM decodes; switching ISM protocols off in the UI.
- [ ] ISM not decoded or identified yet: HT12E/MC145026 encoders, Chuango, DPM, Legrand CAD, Arlec RC10, Brel light switch, Mertik fireplace, Falmec hoods, BFT gate; blinds Faher DC305/DC307, Rohrmotor24, Romotec, Abalon BE301, Lanboo, Yooda, Kaku ASUN650, Intertechno CMR/ITL.
- [ ] ISM sensors: OWL energy monitors, Alecto V4, Auriol V2 and the Auriol models not yet decoded (4-LD5661 and older), TFA 30.3222.02, Imagintronix/Opus soil sensors (and the Imagintronix sum variant of Alecto V3), meat thermometers, Atech-WS308, Unitec W186-F, Rainpoint rain, Tellstick T/H, DIY sensor nodes; Fine Offset WH25/WH51, the Bresser air-quality messages and Oregon v1.
- [ ] ISM alarms and doorbells: smoke alarms (KD101, Flamingo FA20RF/FA21RF, Diamant, Chacon 34126, Nexa 101LC, Alecto SA30/SA33, RM174RF), doorbells (SelectPlus, Byron, Deltronic, RL-02, Kaku ACDB 6500BC, Heidemann HX, Elro DB270, Nexa LML-710, Plieger York, SilverCrest Z31370-TX, Friedland EVO/D515, Medion, Envivo, Synapse, Forrinx, IDK CAR-200, ELEC EDB-40), PIR/door/window sensors (Atlantic/Meiantech, Ajax Chub Varel, Aritech, Friedland DC4/DC44/DC55, Starlux, Lobeco NX-450N, ELMES, Sigmatek, Evology, Konig, YW security, Broadlink S1C, Kerui D025/D026).
- [ ] ISM 868 MHz: the X2D family (Tybox, Calybox, Deltia, TYXIA, X2D alarm/motion/smoke/shutter), Atlantic/Focus MD-210R, Hörmann remotes, Visonic 868, Smanos, Woonveilig, Egardia, Danfoss TP4000, Vaillant VRT 340f, CalorMatic 340f, WS3900; heating thermostats (British Gas RC Plus, Drayton Digistat +2RF, Worcester Bosch DT10RF, Hager, Smartwares SH5-TDR-A).
- [ ] ISM 2.4 GHz: MiLight/LimitlessLED, MySensors, NRF DIY sensor nodes, Philips Living Colors gen 1, Ikea Ansluta.
- [ ] ISM building blocks: Manchester for OOK pulse trains (FA500, Koppla, TRC02, X2D; the weather slicers in `weather.rs` can be reused), parity + XOR checksums (Powerfix), CRC-16 (2.4 GHz links), unit helpers (°F, wind direction, BCD).
- [ ] ISM tools: a decoded-packet trace, a compact raw-pulse text format, forcing a family when auto-detection is wrong, an adjustable RSSI threshold, pulse-list input for the identify tool, a regression corpus of real captures, a quarter-wave antenna note in the ISM help.
- [ ] Shared Scan engine for the rest: FM/RDS station list; FPV/ATV channel tables (its scan batches results in `Done`, reshape first); digital voice scan list, survey and RadioID repeaters; pager bands; ACARS all European channels at once; ISM/Z-Wave/wM-Bus/LoRa sub-bands and EU868 channels; BLE 37–39 and Zigbee 11–26 (HackRF); HF band hopping for FT8/WSPR/JS8/RTTY/SSTV/NAVTEX/DSC; weather satellites: "next passes" and automatic start.

## 3. App

- [ ] Sweep and Monitor overviews: "Hide as known", pinning, and filters (min dB, continuous/bursty, only new).
- [ ] TEMPEST "Try them all": run the test on each suggested frequency in turn; needs a queue in the emissions test runner that waits for each retune to settle.
- [ ] Monitor Rings: "rising" per channel (today only channels in the live watch can rise; logged signals never do).
- [ ] 📶 Monitor settings are not saved between runs: band, range and "Signals that count" start from the default (the overnight watch list is saved).
- [ ] A trunked decoder's voice channel can give one error banner on a source switch.
- [ ] Only the newest SetDeviceSettings is kept while the radio is lent: a partial one drops an earlier one with other keys (`shortcut:` in engine.rs).
- [ ] Trunk following runs only for the front radio tab.
- [ ] Conversation hunter: one radio sweeps a wide span and logs bursts above the noise floor; a second radio (or a receiver on the same one) jumps to each active frequency and stays while the squelch is open. Constant carriers ignored. Activity list, lockouts.
- [ ] Activity monitor: "busier than usual" trends, the week grid, 1 s rows on disk (planned: 1 s 7 days, 1 min 90 days, 1 h for ever); a gap before a transmission ends; a busiest list; webhook and desktop notifications; short IQ/audio snippets of new activity with click-to-listen; a zoomable 1 s timeline; Parquet export; a second radio sweeping while the first listens.
- [ ] Channels: frequency ranges in the activity monitor and scanner.
- [ ] Passive radar: GMSK demod-and-remodulate for a cleaner GSM reference with two receivers.
- [ ] Signal ID: a download that stops partway does not resume. Space weather: no MUF/E-skip (no documented SWPC JSON feed).
- [ ] Licence registers: US import peaks ~1 GB (in-memory sort); hover shows on the spectrum, not yet on the selected receiver.
- [ ] Spectrum (SDR++, gqrx, SDRangel): min hold, FFT window, overlap and averaging modes, colour maps, FPS cap, peak-hold speed, Fill/Histogram modes and trace styles, dBm/dBV and linear scale, separate plot and waterfall dB ranges, zoom on power and time axes, zoom buttons, grid intensity, band-plan overlay (SDR++ has 22 regional plans), saved channels drawn with tags and colours, peak markers, measurements (channel power, SNR, occupied bandwidth, ACP, THD, SINAD, SFDR, mask test), spectrum calibration, a status line with RBW and cursor power, phosphor display, 3D spectrogram, spectrum memories, export as CSV or image.
- [ ] Waterfall (gqrx, SDR++, SDRangel): timestamps and time span, Avg/Sync modes, save as image, clear, show/hide, placement.
- [ ] Receiver (gqrx, SDR++, SDRangel): filter shapes and asymmetric cut, SSB filter bank, RIT, binaural and flip, NB2, WFM OIRT stereo, stereo blend and retuning to an RDS alternative frequency, noise reduction for NFM/WFM, squelch gate and delta squelch, CTCSS notch, audio high-pass, AM boxcar filter, receive profiles, audio FFT/waterfall, AFC, demod scope and audio analyser, "no limits" tuning, an off switch per receiver, an RNNoise-style denoiser.
- [ ] Recording (SDR++, gqrx, SDRangel): per-VFO sound files, skip silence, a level meter, choice of folder, record only while the squelch is open, recordings on a schedule, −6 dB headroom, SigMF IQ, `.sdriq`, playback seek/loop, WAV playback through the audio panel.
- [ ] Window (SDR++, gqrx, SDRangel): fullscreen (F11), light and other themes, a manual high-DPI scale, editable VFO colours, gqrx-style hotkeys and configurable key bindings, named configurations, feature presets, a saved panel layout and tiled workspaces, a reorderable side panel, scroll to tune, a release update check.
- [ ] Map and space (SDRangel): rotator control (GS-232/SPID/rotctld), star tracker, sky map, radio astronomy and noise figure, SID chart, aircraft/airport databases, weather and OpenSky, ACARS merged into the aircraft list, 3D globe, heat maps, imagery. Map overlays: repeaters, EiBi, other web SDRs (OpenWebRX+).
- [ ] DX cluster spots on the spectrum; offset and SNR tooltips; a dropped-frame indicator (gqrx, SDR++).
- [ ] Skimmers (CW, RTTY); chat and callsign lookup; PSKReporter/WSPRnet upload (OpenWebRX+).
- [ ] Scanner: level, linger time and interval for range scans (SDR++); a multi-frequency scan list in the CLI (rtl_fm style).
- [ ] Transcription: CUDA/Vulkan builds of Whisper.
- [ ] UX leftovers: master volume and mute per tab plus per-VFO volume; dim out-of-range presets; queue a preset when no VFO exists; keep VFO labels inside the view; document double-click and axis drag in Help; drawn icons instead of emoji; "Channels" → "Presets" naming, also in the CLI; CLI help text; a `remote state` summary (`--json` for raw); the same meter scale and units on desktop and web; audio resampling for sound cards that are not 48 kHz; file/audio clock-drift correction.
- [ ] Antenna tab ideas: Yagi, discone, QFH, a dish calculator (SDRangel), SWR/bandwidth estimate.
- [ ] Digital FPV from a ground station (RTP video and MAVLink), only if wanted.
- [ ] SDRangel long tail: PER tester, IoT and VISA instrument control, LimeRFE, jog dial (ShuttleXpress), a large frequency display with TTS, pager message routing, a connections view; Discord presence (SDR++, low value).

### Flowgraph (design and order in docs/specs/flowgraph.md)
- [ ] SigDigger estimators and inspectors: FAC and nonlinear baud estimators, x²/x⁴/x⁸ and cyclostationary spectra (also in the analyser); "Inspect in flowgraph" with CMA equaliser and symbol recorder.
- [ ] Bits and FEC blocks: access-code correlator, descramblers, pack/unpack, differential decoding, Viterbi, Reed-Solomon, CRC-16/32, IL2P, Wpcr, Burst to PDU.
- [ ] .grc import: YAML reader, id mapping table, parameter expression evaluator, placeholder report.
- [ ] Files and time window: SigMF reader; "Run on marked signal" over IQ marked in the waterfall.
- [ ] Long tail: FFT channel filter and polyphase channelizer, impairment blocks, drift and power inspectors, generic OFDM, wavelets, socket/ZeroMQ outputs, a per-instance sample-rate hook in `sdr-plugin-api`; blocks with two inputs (the engine lines up their lengths).
- [ ] ⏸ Transmit blocks (modulators, encoders, radio sinks), only once transmit is opened, behind `sdr_core::tx::check`.

## 4. Devices and remote

- [ ] An rtl_tcp "Share this radio" button in the app (today: `rustsdr rtl-tcp` or `rustsdr-node --rtl-tcp`).
- [ ] Remote listening: HTTPS and Opus audio; UDP audio in stereo and audio over TCP (SDR++, gqrx); one output device per VFO (SDR++).
- [ ] Web receiver: an aircraft map on the web page (needs a tile source the operator chooses).
- [ ] Move the tools that borrow the radio from a thread (DAB scan, DVB-T scan, band scan, DV scan, MCP jobs) to `RadioJob`s, as the FPV scan is, so they run in the browser too; `spawn_worker`, `Loan` and the thread borrower then go.
- [ ] Browser build: DSP in a Web Worker (it runs on the UI thread today); AI analysis via fetch().
- [ ] MCP: trunk following; drone/radar/DF need hardware. The recording size check fails only after the job has started.
- [ ] Network inputs: SpyServer, rsp_tcp, KiwiSDR and SDR++ Server clients, only with a public protocol description; raw IQ over TCP/UDP; sound card as IQ input; SigMF file input and a local loopback input/output (SDRangel); a UDP transport for nodes.
- [ ] IQ out (SDRangel, SDR++): IQ over UDP, a per-channel IQ sink with SigMF, a remote sink with FEC, per-channel rtl_tcp or WebSocket IQ.
- [ ] Input corrections (SDR++, gqrx, SDRangel): invert IQ, user decimation, IQ/DC correction and balance toggles, fractional PPM on every radio, offset tuning, baseband filter bandwidth, antenna choice, SDRplay IF mode and notch, Airspy HF+ AGC/attenuation/HF LNA, BladeRF bias tee.
- [ ] Native Airspy, Airspy HF+, SDRplay v3, Pluto, Lime and BladeRF drivers (today through SoapySDR). Not supported at all: FUNcube Pro/Pro+, Perseus, RFspace/NetSDR, Hermes Lite 2/HPSDR/Red Pitaya, Fobos, RFNM, Harogic, Aaronia Spectran, HydraSDR, DragonLabs, SDDC/RX888, KC SDR, XTRX, FreeSRP, UmTRX.
- [ ] rigctl `RECORD`/`AOS`/`LOS`/`IQRECORD` start the ⏺ recorder; rigctl `RDS` and `p RDS_*` read the RDS decoder (gqrx); an allowlist if the server ever serves other hosts; a rigctl client that follows the rig's dial as its panadapter (SDR++).
- [ ] A REST API (SDRangel-style) with SwaggerUI docs, a reverse API and a scripting API; a WebSocket spectrum server; MCP tools that manage configurations.
- [ ] Pi node: setup file on the boot partition, logs in RAM, watchdog, A/B updates; a WebSocket transport for nodes; several listeners per radio; the Pi's own Bluetooth in the presence counter.
- [ ] Transmit on the HackRF, research only (TRANSMISSION.md; every path needs the transmit rules in KNOWLEDGE.md: explicit enable, per-segment power limit, SRD duty-cycle limit, timeout, ON AIR state): modulators (AM, NFM, WFM, SSB, file and test source first; SDRangel's long list after), PTT interlock, other TX outputs (SDRangel), JS8 and ATV transmit, transmitting as your own devices (never rolling-code replay).

## 5. JS8Call

- [ ] Check against real JS8Call: WAV round trip both ways, also at low SNR with added noise (spec open question 2).
- [ ] MULTI decode (all speeds at once); Turbo renamed "JS8 40"; Ultra mode; OSD decoding and the 3.x/4.x decoder gains (coherent likelihood, SIC, soft combining, frequency tracker).
- [ ] Clock-drift tools; DT in the list; no transmit below 500 Hz offset or while a directed message is being received; a ±10 Hz RX-offset filter for undirected text; a decode band-limit filter.
- [ ] Composer: typeahead, saved messages and macro variables, repeating heartbeat and CQ, Tune carrier, composer pills, a reply button with three targets, `HW CPY?`, word suggestion, configurable end-of-transmission and missing-frame markers.
- [ ] Call activity table (grid, distance, azimuth, icons, heard graph, context menu) and a per-band activity DB; offset markers on the waterfall, QSY to centre; a UTC clock; a JS8 signal meter and attenuation fader; save RX periods as WAV; RX callsign blocklist.
- [ ] Groups (joining) and settable INFO/STATUS/CQ/HB/reply texts; allow/block lists; @ALLCALL opt-out; HB ACK rate limit and blacklist, intelligent HB ACK, HB paused in a QSO.
- [ ] Inbox: delete and management; `RETRIEVE MSG` push; waiting-message counts in MSGS?/HB/MSG replies; check Latin-1 letters.
- [ ] PTT by DTR/RTS or a command, a PTT test; CAT serial parameters; split (Rig / Fake It); TCI, DX Lab Commander and Ham Radio Deluxe back ends; QSY; 60 m and 160 m; sound card as receive input and a separate notification sound card; multiple instances and configurations; custom frequency descriptions; band hopping.
- [ ] ADIF log with DXCC (cty.dat) and Log QSO; notifications and sounds; an idle watchdog; APRS-IS/JS8NET; WSJT-X UDP output; N1MM/N3FJP log broadcast; open the log folder from the menu.
- [ ] PSKReporter.
- [ ] API: JSON over TCP and UDP on port 2242 (JS8Call's API.md v3.x message types).
- [ ] JS8 60 (needs a spec pass).

## 6. Security research (own equipment only)

Receive-only; test only on equipment you own. This is not legal advice.
- [ ] TEMPEST: a wide-span waterfall that highlights emissions correlated with your own screen, keyboard or CPU activity.
- [ ] TEMPEST: screen-emanation view (TempestSDR-style: find your own monitor's pixel-clock harmonic, show the recovered frame); HackRF for the bandwidth.
- [ ] TEMPEST: a keyboard-emanation demo (~10–18 MHz, normalise, peak-detect, template-match, per arXiv 2509.00043) for a lab exercise on your own keyboard.
- [ ] TEMPEST guardrails: a notice that it is for your own equipment and defensive testing; no stored captures of others; never aimed at a named person's device.
- [ ] Protocol identifier: a fixed-code/rolling-code flag (two presses compared), RSSI-trigger capture on the ISM bands, feed it into the activity classifier.

## 7. Release and repository

- [ ] macOS signing and notarisation (builds ship unsigned; right-click › Open).
- [ ] Windows code signing (SmartScreen warning); Windows packaging not yet verified.
- [ ] Linux packages: AppImage or .deb with the udev rule; Snap/Flatpak.
- [ ] Prebuilt packages and nightly builds; a Pi package for the desktop app; a Docker image.
- [ ] CHANGELOG.md.
- [ ] SECURITY.md: how to report a vulnerability.
- [ ] CONTRIBUTING.md: code from AGPL-compatible projects only, each copied part listed in THIRD_PARTY.md (rules there); specs (`docs/specs/TEMPLATE.md`) where no public one exists.
- [ ] Issue and PR templates.
- [ ] Dependency majors to upgrade later: see `cargo outdated`.
- [ ] Ports: Android (SDR++, SDRangel), BSD (SDR++).

## 8. Quality

- [ ] An overnight soak test: memory and CPU over a long Monitor and decoder run.
- [ ] An accessibility pass: AccessKit labels on the custom widgets (spectrum, rings, waterfall strip); screen-reader use.
- [ ] Golden IQ files in `testdata/` for every decoder (none yet), e.g. ADS-B frames, AIS messages, an RDS PS name.
- [ ] CAT test against `rigctld -m 1` (the Hamlib dummy rig) in CI.
- [ ] A test with a real panicking plugin.
- [ ] `ui_render` `every_decoder_decodes_on_the_demo_radio` (ignored) stops on a debug assert: the APT image texture is 2080 px wide, over the test's 2048 px limit.
- [ ] `ui_render` `stopping_a_tool_gives_the_radio_back` failed once on a busy machine: flaky under load.
- [ ] Shared code: still per plugin are RS(63,35), RS(44,16) and CRC-12 (DMR), the TETRA K=5 Viterbi, the DAB/DRM/DVB-T Viterbis, and the wM-Bus and TPMS CRC-16s; sdr-remoteid has its own `round_1km`.
- [ ] Stale `shortcut:` comments in `crates/sdr-remoteid/src/lib.rs` (app code and NAN service name are confirmed now).
- [ ] ⏸ Secrets in the OS keychain: secrets.json is AES-encrypted with a built-in password, which only stops casual reading.

### Work done more often than needed (from the CPU audit), worst first

Signal path, per sample or block:
- [ ] GNSS tracking: an f64 `sin_cos` per sample per satellite (up to 14 × 4 MS/s); use a rotating phasor and step the chip index once per period (`gnss/src/track.rs`).
- [ ] GNSS acquisition: 21 Doppler bins × 10 periods of FFT pairs every 10 ms; cache `conj(FFT(code))` per PRN, shift bins for Doppler instead of re-mixing, and slow the sweep once satellites are tracked (`gnss/src/acquire.rs`).
- [ ] Channels at the same offset each mix and decimate the full-rate block (radio + decoder + analyser on one VFO): mix once per offset and decimate once per (offset, factor) in `Session::pump`.
- [ ] LoRa: the header is demodulated again on every 10 ms call until the payload is in, and sync rescans windows it already did; keep both in the packet state (`lora/src/phy.rs`).
- [ ] Resampler: a table interpolation per tap per output; precompute a polyphase bank (`sdr-dsp/src/resample.rs`).
- [ ] `Fir` multiplies by complex taps that are real (low-pass, centred band-pass); keep real taps as `Decimator` does.
- [ ] FT8/JS8/WSPR channel filters: 241–481 direct-form taps per input sample; decimate first or filter by FFT.
- [ ] TETRA training search: about 33 `atan2` per sample with no early exit; decide each symbol once into a buffer (`tetra/src/burst.rs`).
- [ ] DMR/P25/YSF/M17 sync correlators recompute the same window statistics per pattern (`dmr/src/lib.rs`).
- [ ] DVB-T and DAB OFDM: trig per sample and per carrier, and new buffers per symbol; use phasors and scratch buffers.
- [ ] Drone classifier LoRa search: reference chirps rebuilt per snippet and bandwidths searched that the signal's width rules out (`sdr-session/src/classify.rs`).
- [ ] Selcall runs ZVEI1/2/3 and PZVEI on the same 70 ms windows; CTCSS runs 50 Goertzels at the IF rate instead of after decimation.
- [ ] The DMR Viterbi allocates per trellis step; the MBE vocoder uses a direct 256-point DFT.
- [ ] FT8 call-hash table grows for the life of the channel and is searched linearly.
- [ ] Room sweep: the whole result is cloned after every band and `Found::add` searches linearly; send only what changed.
- [ ] Coherent calibration FFTs the reference channel again for every channel.
- [ ] Each sweep hop's noise floor is worked out three times (tracker, watch ranges, heat map); pass the floors in.

App, per frame or per event:
- [ ] Map tab stations (up to 2000), the ISM device grid (up to 2000), the DMR repeater list, the Pi log (500), TETRA messages and an imported DV scan list are laid out in full every frame; draw with `show_rows` or cache the rows.
- [ ] The device monitor rebuilds every BLE and Wi-Fi row each frame though only new ones count (`ui/devmon.rs`).
- [ ] The MCP event log serialises every payload to measure it and copies each spectrum; `mpx` fills the log (`sdr-mcp/src/live.rs`).
- [ ] MCP `identify_signal` reads the whole signal database per call.
- [ ] `rustsdr radar --adsb` scans the whole ADS-B log per interval; walk it once with a cursor.
- [ ] Satellite pass paths and sky chart: about 80 SGP4 look-ups per frame; cache per selected pass.

### Debt: `shortcut:` comments (198 in code)
Each names its limit and when to upgrade. `git grep -n "shortcut:" <path>`:
- [ ] `plugins/channels/dmr` (digital voice and trunking): 33, many `[U]` vendor layouts to check against real captures.
- [ ] `crates/sdr-app` (UI): 28.
- [ ] `plugins/channels/tetra`: 13 (ETSI clauses still to confirm).
- [ ] `crates/sdr-session`: 11.
- [ ] `plugins/channels/gnss`: 10.
- [ ] `plugins/channels/sonde` 7, `drm` 4, `ism` 6, `acars` 6.
- [ ] `crates/sdr-server` 6, `crates/sdr-dsp` 5, `crates/js8` 4, `crates/sdr-remoteid` 3, other crates 8.
- [ ] `plugins/channels/packets` 5, `dvbt` 4, `atv` 4, `cellscan` 3, other channel plugins 15.
- [ ] Device plugins 9 (`rtlsdr` 3, `rtltcp` 2, `coherent` 2, `hackrf`, `node`, …); adapters 11 (`rig` 3, `licences` 2, …).

The ones users will notice most:
- [ ] Audio output fails if the sound card cannot run at the stream rate: no resampling (`adapters/audio`).
- [ ] An open squelch on pure noise counts as speech for transcription (`adapters/stt/src/vad.rs`).
- [ ] A trunked voice channel can show an error toast on a source switch (`crates/sdr-app/src/app.rs`).
- [ ] Testing a rig address blocks the UI up to 2 s (`ui/transmit.rs`); marking mixes on the UI thread up to ~0.3 s (`ui/mark.rs`).
- [ ] A marked recording stays in memory until the app quits (`ui/mark.rs`).
- [ ] Long weather-fax charts are cut at the GPU's texture limit (`ui/decoders.rs`).
- [ ] The web receiver sends uncompressed mono PCM, ~768 kbit/s per listener (`sdr-server/src/web.rs`); `rustsdr remote` speaks http:// only (`remote.rs`).
- [ ] M17 lost frames are not filled with silence, so the audio runs together (`dmr/src/m17.rs`).
- [ ] The browser build runs DSP and FT8/JS8/WSPR decoding on the UI thread (`sdr-app/src/engine.rs`).

## 9. Open questions

- [ ] Danish specifics the decoder pages left blank: which DAB blocks Danish ensembles use; which NAVTEX stations cover Danish waters; Danish DMR repeater frequencies; Danish pager networks; whether 2G GSM is still on air; Meshtastic/Z-Wave activity in Denmark.
- [ ] Repeater list country: default is Denmark; no offline country-from-location lookup yet. Add one?
- [ ] Artemis on macOS: set up a permanent `~/Artemis` copy, or leave it in a temp folder?
- [ ] Export back to DSD+ file formats (import only today)?
- [ ] JS8Call replies: keep them click-to-send, or allow automatic replies like JS8Call?
- [ ] Zigbee: decrypt with the user's own network key? Today only wM-Bus, Z-Wave and LoRa decrypt, each with a key the user entered.
- [ ] Third-party plugins loaded at run time (SDR++): not in v1 by design; if wanted, a WASM-component host over the same traits.
