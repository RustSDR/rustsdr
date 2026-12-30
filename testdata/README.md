# Golden tests on real recordings

`testdata/golden.sh` downloads real recordings that other open-source projects publish under an
open licence, at a pinned commit, and runs our decoders on them. Each test checks what the decoder
must still find, so a change that decodes less fails. The recordings stay in this folder and are
never committed (`.gitignore`); the first run downloads about 80 MB.

| Decoder | Recording | Source and licence | Check |
|---|---|---|---|
| ADS-B | `adsb/modes1.bin`, 8-bit IQ at 2 MS/s | antirez/dump1090 `testfiles/` (BSD-3-Clause) | at least 319 messages; one aircraft, 4D2023 AMC421, at its position |
| FT8 | `ft8/*.wav`, 62 periods at 12 kHz with WSJT-X's decodes in `*.txt` | kgoba/ft8_lib `test/wav/` (MIT) | at least 85% of WSJT-X's decodes (90% when added) |
| WSPR | `wspr/150426_0918.wav`, one 2-minute slot of 12 kHz 16-bit audio | WSJT-X project's WSPR sample (GPL-3.0) | the three strong decodes WD4LHT EL89, ND6P DM04 and W3HH EL89 (our decoder also reads W5BIT, KI7CI and W3BI down to -30 dB). No published decode list; each is an FEC-checked Type 1 message whose grid matches the licensed station, so WSPR's own coding is the reference |
| HFDL | `hfdl/hfdl_21931khz.wav`, 8 s of IQ at 24 kHz | airframesio/xng `crates/xng-mode-hfdl/tests/data/` (Apache-2.0), cut from a sigidwiki recording (CC BY-SA) | the squitter dumphfdl reads: ground station 4, frame 2397 |
| HFDL | `hfdl/hfdl_21931khz_full.wav`, the whole 127 s recording, float IQ at 20.25 kHz | sigidwiki HFDL page, from skip.land (CC BY-SA) | at least 45 events (38 PDUs; dumphfdl reads 36 here, 37 resampled to 24 kHz), with THY8DE's performance report |
| Inmarsat aero | `aero/aero_600.wav`, 12 s of 600 bit/s P-channel audio | airframesio/xng `crates/xng-mode-aero/tests/data/`, from JAERO's sample (MIT) | the ACARS messages from B-16333 and HL8217 |
| Inmarsat aero C-band bursts | `aero/aero_burst1.wav` and `aero/aero_burst2.wav`, 6.8 s each of 1200 bit/s T-channel audio, two bursts per file | airframesio/xng `crates/xng-mode-aero/tests/data/`, from JAERO's samples (MIT) | the ADS-C messages xng reads: C-GGTS's B6 `/YQXE2YA.ADS.C-GGTS07224…` and AES AE04D9's H1 `#M1B/B6 YQXE2YA.ADS.…`, each joined from both bursts |
| Cubesats | `cubesat/*.wav`, twenty-two FM-demodulated satellite passes (AX.25 AFSK, G3RUH 4800/9600, AX100 in both modes, U482C, CCSDS Reed-Solomon, SMOG-P and ATL-1 at 1250 Bd with AO-40 and RA frames, BEESAT-9 and TechnoSat Mobitex, CAPE-3's AX5043 FEC frames, Swiatowid's image packets) and in SSB audio FUNcube-1 (BPSK, AO-40 FEC), BY70-1 (9600 Bd BPSK, CCSDS concatenated) and the QO-100 beacon (400 Bd Manchester DBPSK, AO-40 FEC) | daniestevez/satellite-recordings (Unlicense) | at least the frames each gave when added (1 to 27 per file; Swiatowid's 282 Reed-Solomon pieces) |
| STD-C | `stdc/stdc_egc.wav`, 14 s of TDM IQ at 24 kHz | airframesio/xng `crates/xng-mode-stdc/tests/data/`, cut from a sigidwiki recording (CC BY-SA) | the frame xng reads: frame number 5987 (the window holds no EGC message) |
| VDL2 | `vdl2/vdl2_offair.wav`, 6 s of IQ at 50 kHz | airframesio/xng `crates/xng-mode-vdl2/tests/data/`, cut from a sigidwiki recording (CC BY-SA) | two of the three HB-IJW messages xng reads: the A9 EHAM ATIS and the _d (LX072K) |
| COSPAS-SARSAT | `sarsat/epirb.wav`, one first-generation EPIRB burst, IQ at 37.5 kHz | airframesio/xng `bench/data/` (Apache-2.0), from sigidwiki | the message xng reads: `A00B0CB61FC0FF02A3C6779F3C0010`, hex ID `4016196C3F81FE0`, country 512, national location PLB |
| ISM | `ism/steckdose_anlernen.complex` (FSK) and `ism/ook_overshoot.complex16s` (OOK), raw IQ read as 1 MS/s | jopohl/urh `tests/data/` (GPL-3.0) | the 408 FSK bits after the preamble that URH demodulates; PT2262 code `01FF1FF10100` (no published reference) |
| Meteor LRPT | `lrpt/meteor-m2-4.cu8`, 2.4 s of Meteor-M N2-4 at 72k OQPSK, RTL-SDR IQ at 1.024 MS/s, 150 kHz below the signal | RodeanAzari/ccsds-meteor-lrpt-receiver `data/samples/` (MIT) | all 20 frames SatDump decodes from it (11 when added) |
| NOAA APT | `apt/test_11025hz.wav`, an 822 s pass as FM-demodulated audio | martinber/noaa-apt `test/` (GPL-3.0) | at least 1504 of 1626 lines locked (when added; no published reference) |
| APRS | `aprs/aprs.wav` and `aprs/aprs_random.wav`, FM-demodulated audio at 24 kHz | handiko/gr-APRS `WAV/` (GPL-3.0) | at least 82 and 69 frames whose CRC checks (when added; no published count) |
| Flowgraph: the decoders opened as graphs | the APRS, ISM OOK, ADS-B and NOAA APT recordings above; the audio ones FM-modulated again (APRS at 48 kS/s, 3 kHz deviation; APT at 50 kS/s, 17 kHz) | as above | APRS: within 5 % of the APRS decoder on the same IQ (82 and 69 packets, all of them); ISM OOK front end, its pulse level at 0.7: PT2262 `01FF1FF10100` and nothing the decoder does not find; ADS-B: within 5 % of the decoder's messages (320 of 320), its one aircraft 4D2023 AMC421; APT: within 1 % of the decoder's locked lines (1520, the decoder 1497); the NFM, AM and USB receivers, given the APRS audio each its way: RMS −30 to −3 dBFS, nothing clipped, and the APRS demodulator reads within 5 % as many frames from what they play as from the recording (all 82 and 69) |

Openly licensed recordings for more decoders, still to wire up:

| Decoder | Recording | Source and licence |
|---|---|---|
| Cubesats, packet | about 85 more satellite WAVs | daniestevez/satellite-recordings (Unlicense) |
| DSC | VHF calls as WAV | airframesio/xng `crates/xng-mode-dsc/tests/testdata/vhf/` (Apache-2.0) |
| COSPAS-SARSAT, second generation | `sgb/sgb_*.cs8` | airframesio/xng `bench/data/` (Apache-2.0), from dec406 (MIT) |
| ISM (OOK/FSK) | more URH captures | jopohl/urh `tests/data/` (GPL-3.0) |
| GPS L1 | none open yet: PySDR's recording is non-commercial (CC BY-NC-SA) | — |
| DAB | `andimik_hardbits_*.bin`, raw baseband zips (large) | williamyang98/DAB-Radio release `raw-iq-data` (MIT repository) |

Known gaps on wired recordings:

- VDL2: xng also reads HB-IJW's B9, and dumpvdl2 reads B9 and an AVLC RR frame. The window's
  other bursts start with a power spike and then a dip to the noise floor over the unique word,
  and our sync finds none of them.
- COSPAS-SARSAT: the second-generation decoder (`plugins/channels/sarsat/src/sgb.rs`) has not been
  run on xng's two second-generation bursts (`sgb_*.cs8`, with dec406's published messages) yet.
- ISM: URH reads 18 FSK messages in `two_participants.complex16s`; our front end finds no burst in
  it (read as 1 MS/s).
- Flowgraph: POCSAG 1200, RTTY 45.45 Bd, FFSK 1200 (MDC1200, FleetSync) and AIS channel A have no
  openly licensed recording yet, so their opened graphs are tested on synthetic signals only. The
  ISM front end is not run on `steckdose_anlernen.complex`: that capture is FSK, and the opened
  graph is the OOK front end.

No openly licensed AIS or RDS recording was found; radiolab81/AIS_Decoder's recordings have no
licence and PySDR's are non-commercial, so those stay local-only tests.
