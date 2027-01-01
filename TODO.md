# TODO

What is missing or still required, by theme, split across the files in [`todo/`](todo/) so each is small enough to scan. This page is the index: the themes below, and a **by-radio** guide for seeing at a glance what can be built now. Design decisions and history are in KNOWLEDGE.md (§ Design decisions and history); what other apps have is in § Parity with other apps. A source app in brackets, e.g. (SDR++, gqrx), means that app has the feature. Delete an item when it is merged; git history keeps it.

Legend: 📡 needs hardware · ⏸ later, by choice

Done so far: the receiver, the decoders, sweeps and the Monitor, MCP, the web receiver and the browser build are built and tested on the demo radio; docs/guide.md describes what works.

What blocks the rest:
- **Hardware or real recordings** (§ 1, and the "on a real recording" and "no frame facts" lines in § 2 and § 8): radios, antennas, a dish, real networks, and captures of the ISM devices whose frames are not published. Most DMR, TETRA and GNSS `shortcut:` comments wait on real captures too.
- **Licence or missing specs:** SpyServer (no public protocol), DVB-T2 (ETSI EN 302 755 to read first), Parquet (only the large Arrow crate writes it), MUF/E-skip (no documented feed), code signing (paid Apple and Windows certificates).
- **A decision from the owner:** § 9.
- **Everything else** is software that can be built without a radio.

## By theme

1. [Hardware checks 📡](todo/01-hardware-checks.md)
2. [Decoders](todo/02-decoders.md)
3. [App](todo/03-app.md)
4. [Devices and remote](todo/04-devices-and-remote.md)
5. [JS8Call](todo/05-js8call.md)
6. [Security research](todo/06-security-research.md)
7. [Release and repository](todo/07-release-and-repository.md)
8. [Quality](todo/08-quality.md)
9. [Open questions](todo/09-open-questions.md)
10. [From the knowledge sources](todo/10-knowledge-sources.md) — the biggest file; it has its own "Jump to a source" list at the top.

Cross-references across files still read "§ 1", "§ 4" and so on: each number is the matching file above. "above"/"below" always stay inside one file, because every numbered section is kept whole.

## By radio

Most open work is **software you can build and test with no radio** — on the demo radio, on synthetic signals, or on a recording. A radio is for *verifying* the result. The groups below point at the files, and at named sources inside the large § 10.

### No radio needed (build and test now)
The bulk of the open work:
- [§ 8 Quality](todo/08-quality.md), [§ 9 Open questions](todo/09-open-questions.md) — software; the only hardware part is the on-air or recording check at the end.
- [§ 2 Decoders](todo/02-decoders.md), [§ 3 App](todo/03-app.md) and [§ 5 JS8Call](todo/05-js8call.md) hold only blocked items: each is a table of what blocks an item and when it was last tried.
- Driver and network-source code in [§ 4](todo/04-devices-and-remote.md) — the device itself is only needed to verify.
- In [§ 10](todo/10-knowledge-sources.md) (tables per source; the "Not started: software" rows), the ports that run on generated signals, recordings or RustSDR's own decodes: qFT8 keyboard modes and the MUF/foF2 map, the two-papers presence/privacy work, airframes-mcp (ACARS positions, the MCP tools), Wavescribe transcription, BlueWatch triage and rollups, the Inmarsat-C pointing-aid maths, GNSS signal simulation (offline IQ), GNSS carrier phase and RINEX export, the OFDM-radar and passive-radar DSP, and the software TEMPEST items (FFT autocorrelation, auto resolution/refresh search, re-sync).

### RTL-SDR (you have one connected)
Receive-side checks and features within the dongle's ~24–1766 MHz:
- [§ 1 Hardware checks](todo/01-hardware-checks.md): the RTL-SDR lines — bias tee, `direct_sampling`, the FC0013 tuner, the Blog V4, the dongle spec questions, and the VHF on-air decodes.
- On-air verification of § 2 decoders the RTL-SDR can hear: ADS-B, ACARS/VDL2/AIS/APRS, ISM 433/868, TPMS, DAB, the DVB-T finder; HF through an upconverter or direct sampling.
- In [§ 10](todo/10-knowledge-sources.md): HD Radio (OpenDial/Airwaves), digital-radio-monitor, Hesperos DX scanner and beacons, SDR-Receiver/RAQIA fast scan and retune, the meteor-scatter counter on GRAVES, TDOA with RTL-SDR nodes, and the Quansheng and ATS-Mini serial radios (plus the pi-radar serial sensor).

### HackRF (wideband / transmit)
- [§ 4](todo/04-devices-and-remote.md): the HackRF transmit-for-learning chain and the flowgraph transmit blocks.
- Wideband receive: FPV, DECT, Zigbee, DATV/QO-100 (needs an LNB and bias-T), STD-C/Inmarsat and GNSS L-band, the TEMPEST screen and keyboard labs, and wideband passive radar (full-band DVB-T, Wi-Fi at 2.4 GHz).

### Other or specialised hardware
- Airspy R2/Mini/HF+, SDRplay / Mini SDR, the NanoVNA, a dish + LNA (GOES/MetOp/NOAA), and monitor-mode Wi-Fi or BLE dongles — in [§ 1](todo/01-hardware-checks.md) and [§ 4](todo/04-devices-and-remote.md).
- Coherent / multi-channel: KrakenSDR, the Dragon Labs CR-8, and ESPARGOS/ESP32 arrays — § 1 and § 10 (direction finding, passive radar, Wi-Fi channel-state, GNSS dual frequency and heading).
- Non-SDR: a PC/SC smart-card reader (SIM programming), a microphone network (acoustics), and a motion sensor on your own Mac (the side-channel view) — all in [§ 10](todo/10-knowledge-sources.md).
