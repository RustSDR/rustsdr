> [← TODO index](../TODO.md)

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
- [ ] RTL-SDR with the FC0013 tuner (so far: it streams 2.4 MS/s with no short reads): the usable range at both ends (the driver tunes about 13.4–1897 MHz, the osmocom tuner table says about 22–1100 MHz), the real −3 dB widths of the 6, 7 and 8 MHz IF filter settings, whether reading the VCO calibration with no wait holds, whether demod p0 0x08 powers on at the value the driver assumes, and how even the gain steps are (`docs/specs/rtlsdr.md` open questions 19, 23 and 24).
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

