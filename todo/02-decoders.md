> [← TODO index](../TODO.md)

## 2. Decoders

Nothing in this list can be built right now. Each row says what blocks it and when it was last tried. Move a row back to a checkbox item once its blocker is gone.

| Item | Why it is not built yet | Last tried |
|---|---|---|
| Real recordings for every decoder still unchecked ([survey § What to do first](../docs/open-source-survey.md)) | The openly licensed recordings are already in golden tests. The ones left are local only, have no licence, or do not exist | 2026-12-31 |
| On-air check of the new decoders: BLE 2M/Coded, Zigbee 868/915 BPSK, Z-Wave LR, wM-Bus N channel g, Wi-SUN FEC and mode switch, BeiDou B1I, DVB-T SFN delays, Mondrian, RADE end-of-over callsign, Iridium ring-alert Doppler, EDACS, selective SITOR-B, Falcon 9, DVB-S2 APSK and GSE, Sigfox, Wi-Fi beacons, JT65/JT9/FST4/MSK144 beyond the WSJT-X samples | Checked only against our own transmitters. Needs real signals or recordings. Open questions are listed in each spec (e.g. the LE Coded bit order, the Z-Wave LR chip order, the Wi-SUN whitening start on coded frames, the Sigfox CRC start value) | 2026-12-31 |
| RDS TMC: quantifiers, supplementary information, length of route, start/stop times | Needs a recording with TMC. The full supplementary-code wording is in ISO 14819-2, which is not openly licensed, so codes outside the short own-wording list still show as numbers | 2026-12-31 |
| Demo signal for FreeDV RADE | No open encoder synthesises a lockable waveform, and the decoder is the external librade. Every other decoder has a demo signal | 2026-12-31 |
| DVB-T2, and watching DVB-T in the app | ETSI EN 302 755 is a large new receiver (P1/P2, L1 signalling, 1k–32k OFDM, time interleaver, 16k/64k LDPC), and no licensed T2 capture exists to check it. Video needs openh264 (BSD-2) wired in | 2026-12-31 |
| LRPT 80k interleaved mode on a real recording | No openly licensed recording exists. SatDump, meteor_decode and meteor_demod ship none, and the public Meteor repos hold only 72k IQ or decoded CADUs | 2026-12-31 |
| DECT NR+ (ETSI TS 103 636) | A large new OFDM receiver, with no transmitters in reach to check it | 2026-12-31 |
| Q65 | QRA codes over GF(64) need their own non-binary belief-propagation decoder, a-priori and averaging logic, and many submodes (A–E × 15–300 s). A large port of its own | 2026-12-31 |
| JT65 soft (KV) decoder, shorthand messages, compound calls; slow and fast JT9; MSK40 and 30 s MSK144 | Follow-ups to the hard-decision decoders. Their sensitivity is a few dB short of WSJT-X | 2026-12-31 |
| Wi-SUN and wM-Bus mode N on real networks | No Wi-SUN network is in reach, and nothing was heard at 169.43 MHz | 2026-12-31 |
| tado° V3+ decryption and record tags | Needs a recording whose network key is known. Fragment reassembly is built | 2026-12-31 |
| 868 MHz home automation: Homematic IP, Lutron Clear Connect type A (433.6 MHz), WeatherFlow Tempest sensor link; real recordings for MAX!, Homematic, KNX RF and PCA 301 | No frame facts. Homematic IP has no published sync word, whitening or header. Lutron's public notes lack field offsets, CRC start and coverage, and example frames. Tempest publishes only its channel plan | 2026-12-31 |
| 5G NR MIB on a real cell | Checked on generated signals only. An indoor HackRF heard no sync block on n78; needs a 3.5 GHz or outdoor antenna | 2026-12-31 |
| QPSK31/63, PSK125R/250R/500R, UAT FIS-B radar and airspace shapes, aviation SELCAL, radio clocks (DCF77, MSF, TDF, WWVB) on real recordings | Needs recordings. The dump978 sample has no rain or circles | 2026-12-31 |
| UAT FIS-B: segmented APDUs, products 14–17, several graphic records per APDU, AGL polygons and lines, the parameter flag | No usable source or recording carries them | 2026-12-31 |
| FreeDV on air; librade on Windows (MinGW-w64) | Needs a live transmission and a Windows machine | 2026-12-31 |
| Angel61 voice | SDRangel's GPL-3.0 code exists, but it is 5,000+ lines: four profiles (QPSK and OFDM), its own codes, interleavers, header compression, IP/APRS transport and several codec families. The spec file it points to is missing. A large port of its own | 2026-12-31 |
| RyFi | SDR++'s own experimental link. It has no published frequency or users, and its packets carry no defined content | 2026-12-31 |
| Aircraft Doppler: terrain model for the observer's height, trains as a second source, a real check | Terrain needs an elevation data source. Trains need horn and wheel tone facts. The check needs a recording with tracks of the same day | 2026-12-31 |
| Satellite Doppler on real 137 MHz passes; Starlink and other wideband signals | No recording yet. Wideband signals need a HackRF and more | 2026-12-31 |
| Cubesats BEESAT-1 and SMOG-P (12500 Bd) on real frames | No recording in daniestevez/satellite-recordings | 2026-12-31 |
| DVB-S2X | Its QPSK/8PSK MODCODs need about 30 new LDPC parity tables (EN 302 307-2 annexes). The others need new constellations, per-MODCOD interleavers and S2X PLS signalling. VL-SNR needs its own header. Hams do not use S2X | 2026-12-31 |
| HbbTV | A web-app layer fetched mostly from the internet. It needs a browser engine and third-party downloads, it is not reception, and amateur DATV does not carry it | 2026-12-31 |
| ISM field decoding for the identify-only families (KNOWLEDGE.md § ISM devices); X2D and other 868 MHz devices; CC2500 links | Needs captures | 2026-12-31 |
| ISM not decoded or identified: DPM, Legrand CAD, Arlec RC10, Brel light switch, Mertik fireplace, Falmec hoods, BFT gate; blinds Faher DC305/DC307, Abalon BE301, Lanboo, Yooda | No frame facts | 2026-12-31 |
| ISM sensors: Alecto V4, Auriol V3 Z32171A, Auriol Z31743, Tellstick T/H, Nodo slave sensors | No frame facts | 2026-12-31 |
| ISM alarms and doorbells: smoke alarms (KD101, Diamant, Chacon 34126, Nexa 101LC, Alecto SA30/SA33; RM174RF provisional), doorbells (Deltronic, RL-02, Heidemann HX, Elro DB270, Nexa LML-710, Plieger York, SilverCrest Z31370-TX, Friedland EVO/D515, Medion, Envivo, Synapse, Forrinx, IDK CAR-200, ELEC EDB-40), PIR/door/window sensors (Atlantic/Meiantech and Ajax Chub Varel sensors, Aritech, Friedland DC4/DC44/DC55, Starlux, Lobeco NX-450N, ELMES, Sigmatek, Evology, Konig, YW security, Broadlink S1C) | No frame facts | 2026-12-31 |
| ISM 868 MHz: the X2D family (Tybox, Calybox, Deltia, TYXIA, X2D alarm/motion/smoke/shutter), Atlantic/Focus MD-210R, Smanos, Woonveilig, Egardia, WS3900; thermostats (British Gas RC Plus, Drayton Digistat +2RF, Worcester Bosch DT10RF, Hager, Smartwares SH5-TDR-A) | No frame facts. The X2D layout is an unchecked guess and needs a capture | 2026-12-31 |
| ISM 2.4 GHz: MiLight/LimitlessLED (PL1167), Philips Living Colors gen 1, Ikea Ansluta (CC2500) | Not nRF24 framing. Each needs its own sync word and checked frame facts | 2026-12-31 |
| ISM regression corpus of real captures | Needs captures | 2026-12-31 |
