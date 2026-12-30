# Open-source survey: RustSDR's decoders against the open-source decoders for the same signals

For every RustSDR decoder, this lists the open-source software that decodes the same signals, its license and
whether RustSDR may use it, what it has that RustSDR lacks, the real recordings it publishes, and what to do. It also
lists the radio signals open-source software decodes that RustSDR does not yet. It began as a map for the work ahead.
Much of it has been built since: the Status columns, the "Since then" notes and the rows marked done say what, and
[THIRD_PARTY.md](../THIRD_PARTY.md) lists every port. The project tables further down (the GitHub search) keep their
verdicts as found.

- **Licenses.** Code may be ported only from projects whose license is compatible with AGPL-3.0-only (see
  [THIRD_PARTY.md](../THIRD_PARTY.md), which also says how a port is recorded). "AGPL-OK" in the tables says so per
  project; licenses were checked with the GitHub API and, where it could not tell (or said only "GPL-2.0"), in the
  LICENSE file and source headers. Some projects mix licenses file by file: MMDVMHost has ten GPL-2.0-only files
  (among them `DMRSlot.cpp`, `DMRTA.cpp`, `DMRTrellis.cpp`, `YSFPayload.cpp`, `P25Trellis.cpp`) that must not be used.
- **Recordings** without a license are used locally to test, never committed.
- **Excluded** whatever another project does: proprietary codecs (HD Radio audio, ProVoice, PACTOR II–IV, VARA,
  CLOVER, …), transmitting outside the HackRF learning gate (see [TRANSMISSION.md](../TRANSMISSION.md)), decryption without the user's own key (also
  with a publicly known or maker-wide key), and storing or replaying rolling codes; see [PURPOSE.md](../PURPOSE.md).
- **Maintained** is written as active (pushed within a year), slow (one to three years) or stale.

## How a decoder is improved from this survey

1. Fetch the reference's real recordings and keep them local.
2. Run RustSDR's decoder on them and compare with what the reference decodes (as done for the RS41:
   `real_rs41_recording`, an ignored test that reads a recording path from an environment variable).
3. Port the missing parts to Rust, each with a THIRD_PARTY.md row and a notice in the file.
4. Keep synthetic tests, and add an ignored real-recording test.

## What to do first

**Fixes to decoders RustSDR has** (each would make a real signal decode, not only the synthetic one):

| Decoder | First thing to do | Source | Status |
|---|---|---|---|
| wxsat | Meteor-M N2-3/N2-4 send NRZ-M (differential) OQPSK; the receiver has no differential decoding, so it most likely never locks on a real pass. Add it and the 80k mode | meteor_decode (MIT), SatDump (GPL-3.0) | Done: NRZ-M differential decoding; Meteor-M N2-3/N2-4 LRPT decodes |
| drm | Replace the stand-in tables with the real ES 201 980 tables, coding and interleaving; test on Dream's on-air recordings | SDRangel `modemdrm` (GPL-3.0-or-later) | Done: real ES 201 980 tables, coding and interleaving |
| tetra | Real physical-layer and coding tables in place of the placeholders | osmo-tetra (AGPL-3.0) | Done: real burst layouts, coding and cell messages |
| digital | Run every protocol on real IQ files; BER and RSSI per call, missing CSBK names | dsd-neo recordings (GPL-3.0+), MMDVMHost or-later files | Partly: bit error rate per call, the MMDVMHost CSBK names, P25 tables matched to SDRTrunk and P25 phase 1 decoded off air (ignored test `real_recording`); real IQ for the other protocols open |
| ft8 / wspr / js8 | Run the published real WAVs; stronger FT8 decoding (OSD, a-priori) | ft8_lib (MIT), WSJT-X samples, mfsk-core (GPL-3.0) | Partly: FT8 golden test on real WAVs; OSD and a-priori open |
| aprs | Several slicers in parallel and bit-flip retry; 9600 baud and FX.25 | Dire Wolf (GPL-2.0-or-later) | Partly: 9600 baud G3RUH, weather and telemetry values, golden test on real WAVs; slicers, bit-flip retry and FX.25 open |
| ism | 868 MHz FSK weather sensors, then the common 433 MHz weather stations, each checked on rtl_433_tests (local only) | rtl_433 (GPL-2.0-or-later) | Done: 868 MHz and common 433 MHz weather sensors |
| rds | AF list, PTYN, EON, RT+, long PS, full character table, test vectors | redsea (MIT) | Done: AF, PTYN, EON, RT+, long PS, character table, checked on redsea vectors |
| pager | FLEX from the newer multimon-ng demodulator; real P2000 and POCSAG recordings | multimon-ng (GPL-3.0+) | Done: FLEX at 1600/3200/6400 bit/s |
| adsb | First real test on `modes1.bin`; Comm-B EHS registers (mandatory in Europe), surface positions | antirez dump1090 (BSD-3), xng (MIT/Apache-2.0), pyModeS (GPL-3.0) | Done: golden test on modes1; Comm-B registers |
| ais | Several sampling phases / MLSE; more message types | AIS-catcher (GPL-3.0), xng | Partly: all 27 message types, DAC 1 FI 31 met/hydro, several bit-clock phases side by side (ship162, MIT), NMEA forwarding; MLSE open |
| dvbt | Check on real captures; DVB-T2 (Denmark's only terrestrial TV) | SDRangel `modemdvb` (GPL-3.0) | Open (DVB-T2 is recognised from its P1 only) |
| gnss | First real recording; Galileo OSNMA; SBAS/EGNOS | PocketSDR (BSD-2), galileo-osnma (Apache-2.0) | Open |

**Missing decoders, most worth adding** (by value for a listener in Denmark, then effort):

| Signal | Effort | Receiver | Source | Status |
|---|---|---|---|---|
| DVB-T2 | L | HackRF | SDRangel (GPL-3.0) | Open |
| LoRa APRS (433.775 MHz) | S | RTL-SDR | existing LoRa + APRS decoders | Done |
| LTE cell info (PCI, MIB; SIB1 with a HackRF) | M | RTL-SDR / HackRF | srsRAN 4G, LTE-Cell-Scanner (AGPL-3.0) | Done: PCI, MIB and SIB1 in `cellscan`; also UMTS and 5G NR cell search |
| PSK31/63 and the fldigi modes (Olivia, MFSK, Thor, Hell, …) | M | RTL-SDR + HF | fldigi (GPL-3.0), sdroxide (GPL-3.0) | Partly: PSK31 to PSK500, QPSK31/63, PSK125R/250R/500R; other fldigi modes open |
| HFDL | M | HF | dumphfdl (GPL-3.0), xng | Done |
| Cubesat telemetry (AX.25 9k6, GMSK/BPSK) | M | RTL-SDR | gr-satellites (GPL-3.0), satnogs-decoders (AGPL-3.0) | Done (BPSK and per-satellite values open) |
| COSPAS-SARSAT 406 MHz beacons | S | RTL-SDR | dec406 (MIT) | Done (first and second generation) |
| Inmarsat aero | M | RTL-SDR + L-band | JAERO (MIT), xng | Done |
| DAB data services (SPI/EPG, Journaline, TII) | M | RTL-SDR | SDRangel (GPL-3.0) | Partly: SPI/EPG, TII, DL Plus, packet-mode slideshow, announcements and service following; Journaline open |
| MDC1200 / FleetSync, then MPT1327 | S–M | RTL-SDR | SDRTrunk (GPL-3.0) | Done |
| DVB-S/S2 DATV on QO-100 | L | LNB + RTL-SDR | SDRangel, leandvb (GPL-3.0) | Done (QPSK/8PSK, single TS; APSK, S2X and GSE open; no on-air test yet) |
| VOR/ILS | M | RTL-SDR | SDRangel (GPL-3.0) | Done |
| More WSJT modes (FST4W, Q65, MSK144, JT65/JT9) | M | RTL-SDR + HF | WSJT-X / mfsk-core (GPL-3.0) | Open |
| Wi-Fi beacons from IQ | M | HackRF | FutureSDR (Apache-2.0) | Open |
| BLE sensor adverts (BTHome, Xiaomi, Govee) | S | existing BLE | BTHome (MIT) | Done: BTHome, MiBeacon, Govee, Ruuvi, SwitchBot and many more (`packets/src/ble_sensors*.rs`) |

The full tables follow, group by group. After them, every open TODO.md item is mapped to the project or document that answers it (or marked as plain engineering, hardware or excluded), and every source KNOWLEDGE.md names is re-checked for code that may now be ported. Last, a GitHub search per decoder lists every repository found, with a verdict for each. Projects that were read are logged in
[KNOWLEDGE.md § Provenance](../KNOWLEDGE.md#provenance).


## Group A: aviation and marine

How the licenses were checked: "API" means `gh api repos/<o>/<r>/license` (SPDX id). "hdr" means I read a source-file header
through `gh api .../contents`. "README" means the license is stated in the README. Maintained is based on `pushed_at`.

**The main new find is airframesio/xng.** It is one Rust program, dual MIT/Apache-2.0 (checked in the API, Cargo.toml and
LICENSE-MIT), and active. It covers every decoder in this group and almost every missing one: ACARS, VDL2, HFDL,
Inmarsat Aero, STD-C, Iridium, AIS, ADS-B, UAT, sondes, NAVTEX, DSC, SARSAT, VOR/ILS and DME. Its crates are split per mode
(`crates/xng-mode-*`), and each has a `PROVENANCE.md` file. It is the most direct source to port from, because it is the same
language and a license we can use. Its benchmark claims ("decodes more than dumpvdl2", and so on) are its own and I did not
check them. Some xng features must never be ported, because they break RustSDR's rules: Iridium credential recovery,
GSM IMSI/SMS decoding, and voice from private calls. `bench/README.md` there is a catalogue of real recordings with their
sources (`bench-fixtures-v1` release assets).

---

### adsb — Aircraft map (ADS-B / Mode S)
Our decoder: 1090 MHz PPM at 8 MS/s internally, CRC-24 with 1-bit repair and 2-bit repair of the least confident bits (DF17/18 only), DF4/5/20/21 altitude and squawk,
and ADS-B TC 1–4 (callsign), TC 9–18 (airborne position, global and local CPR) and TC 19 subtypes 1–2 (ground velocity).
Nothing else is parsed. The only recording it was checked on is synthetic: `TODO.md` still lists "ADS-B with a 1090 MHz
antenna" as open.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| airframesio/xng `xng-mode-adsb` | MIT OR Apache-2.0 (API + Cargo.toml) | yes | Rust | active | Surface positions, Comm-B BDS 1,0/1,7/3,0/4,0/4,4/4,5/5,0/6,0, TC 29 target state, TC 31 operational status (version, NACp/NIC/SIL), emergency status, DF18 TIS-B/ADS-R tagging, two-sighting phantom rejection, SBS + Beast output, Mode A/C | `bench/data/modes1.cu8` (from antirez); `adsb_quiet_24m.cu8` false-positive ceiling (96 MB release asset, no license stated) | Port the BDS/TC parsers and phantom rejection |
| junzis/pyModeS | GPL-3.0 (API) | yes | Python | active | Every BDS register (EHS 4,0/5,0/6,0, MRAR 4,4), Gillham (Q=0) altitude, surface position, uncertainty (NUC/NIC/NAC), ACAS, 1030 MHz uplink | `tests/` has hex message vectors per BDS/TC (GPL-3.0) | Use as field-exact oracle and test vectors |
| wiedehopf/readsb | GPL-3.0-or-later (hdr `mode_s.c`) | yes | C | active | 2-bit error repair (optional), position-reliability scoring, Beast/SBS/JSON (tar1090) output, MLAT timestamps | none | Reference for track trust and outputs |
| flightaware/dump1090 | GPL-2.0-or-later (hdr + LICENSE text) | yes | C | active | Same as readsb (older); Mode A/C (`--modeac`) | none | Reference only |
| antirez/dump1090 | BSD-3-Clause (API) | yes | C | active | Original | `testfiles/modes1.bin`, 714 KB, BSD-3 | **Use `modes1.bin` as our first real ADS-B test** |
| f4exb/sdrangel `demodadsb` | GPL-3.0 (API) | yes | C++ | active | BDS decoding, airport/aircraft databases, map | none in repo | Reference only |

Verdict: **gaps.** First, test on a real recording (`modes1.bin`). Then port the Comm-B EHS registers (BDS 4,0/5,0/6,0):
Mode S EHS is required in much of Europe, so Danish traffic replies with them. Also port TC 5–8 surface positions (Kastrup
ground traffic), TC 28/29/31, Gillham altitude, and an SBS/Beast output port.

**Since then:** the Comm-B registers (BDS 1,0 to 6,0), surface position, airspeed, status, target state, operational
status and TIS-B/ADS-R are ported from rs1090 (MIT) and pyModeS (`adsb/src/modes.rs`), `modes1.bin` is a golden test
(`testdata/golden.sh`), and UAT 978 MHz with FIS-B is in the same plugin. Still open: Gillham altitude, Mode A/C and an
SBS/Beast output.

### acars — ACARS & VDL2
Our decoder: ACARS (AM MSK 2400 bit/s, ARINC 618 blocks, multi-block join) and VDL2 (D8PSK, header FEC, RS, AVLC).
Only ACARS carried over AVLC is shown; XID and X.25/ATN frames are skipped. One channel per instance. Two parts are
unconfirmed on air, by the code's own `shortcut:` notes: the VDL2 scrambler tap placement (since settled on a real
recording) and the ACARS CRC bit order/initial value. Positions are not taken from the message text.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| szpajder/libacars | MIT (API) | yes | C | active | ARINC 622: FANS-1/A ADS-C (positions), CPDLC, MIAM file transfer, Media Advisory, OHMA | `examples/` decode apps (message text in, MIT) | **Port ADS-C + CPDLC + Media Advisory** |
| szpajder/dumpvdl2 | GPL-3.0 (API) | yes | C | active | Many VDL2 channels at once, XID (ground-station frequencies, handoff), X.25/CLNP/COTP/IDRP reassembly, ATN CPDLC, ground-station names file | none | Port the XID parse and the multichannel channeliser |
| airframesio/xng `xng-mode-acars`, `xng-mode-vdl2`, `xng-acars` | MIT OR Apache-2.0 | yes | Rust | active | Everything above, plus FEC by syndrome-table bit repair, label parsers (H1 `*POS`, 16/32/17, Q-series OOOI, 4J/5U weather, PDC/D-ATIS), FRMR, ATN-B1 CPDLC tables | Release assets `acars_100k.cs16` (131.500 MHz) and `vdl2_opflasher_105k.cs16` (136.800 MHz), no license stated | **Check our scrambler and CRC against these recordings**; port the label parsers |
| airframesio/acars-decoder-typescript | MIT (API) | yes | TS | active | Label-by-label parsers (positions, OOOI, weather) | Unit tests with real message text (MIT) | Alternative source for label parsers |
| f00b4r0/acarsdec (TLeconte's is archived) | Headers: "GNU Library GPL version 2", no "or later" (hdr); API says GPL-2.0 | **no** (LGPL-2.0-only) | C | active | Many ACARS channels from one dongle, 1-2 bit CRC repair | `test.wav` in TLeconte/acarsdec (same license; use locally, do not commit) | Read only; do not port |
| TLeconte/vdlm2dec | Same headers as acarsdec (hdr) | **no** | C | slow (archived) | VDL2 | none | Skip |

Verdict: **unverified on air.** The top task is to run both modes on xng's two release recordings to confirm the VDL2
scrambler and the ACARS CRC. Then port libacars (MIT) for ADS-C positions, which puts aircraft on the map without ADS-B,
and add multichannel ACARS (already in TODO). Showing CPDLC text is a question for the user under the same "company
communications" rule as ACARS.

**Since then:** ADS-C basic reports put aircraft on the map, HFDL (several channels of one capture at once) and Inmarsat
Classic Aero (P- and T-channel) are in the same plugin, and xng's off-air VDL2, HFDL and aero recordings are golden
tests. XID and ATN frames are still skipped, and positions in message text are not read.

### ais — Ships (AIS)
Our decoder: both channels at ±25 kHz, FM discriminator, one zero-crossing bit clock, NRZI/HDLC/CRC. Message types
parsed: 1–3, 4, 5, 18, 19, 21, 24 and 27. Raw `!AIVDM` text only on the command line, with no UDP/TCP NMEA output (TODO:
"NMEA forwarding to OpenCPN"). Tested on synthetic GMSK and published sentences only.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| jvde-github/AIS-catcher | GPL-3.0 (API) | yes | C++ | active | Several demod models (several sampling phases in parallel, coherent), better weak-signal decoding, NMEA UDP/TCP/HTTP, JSON for all types, web map | none in repo | **Port the multi-phase / coherent demodulator** |
| M0r13n/pyais | MIT (API) | yes | Python | active | Field decode of all 27 types plus common ASMs (DAC/FID) | Large NMEA sentence test set (MIT) | **Use as field oracle and port the type tables** |
| schwehr/libais | Apache-2.0 (LICENSE file; API says NOASSERTION) | yes | C++ | active | ASM decoders: DAC 1 (met/hydro FI 31, area notice), DAC 200 inland, others | `test/` NMEA data (Apache-2.0) | Port ASM met/hydro |
| airframesio/xng `xng-mode-ais` | MIT OR Apache-2.0 | yes | Rust | active | Types 1–27, ASM DAC 1/200/235/250, SART/MOB/EPIRB-AIS tagging, 16-state GMSK MLSE + SIC, NMEA TCP/UDP | `ais_96k.cs16`, 5 min off-air, 115 MB release asset, no license stated | Port the MLSE demod and type 6/8/9/12/14 parsers |
| dgiardini/rtl-ais | GPL-2.0-or-later (hdr `main.c`) | yes | C | active | Simple two-channel decoder, NMEA UDP | none | Reference only |
| wb2osz/direwolf | GPL-2.0-or-later (hdr `src/ais.c`) | yes | C | active | Basic AIS | none | Skip |
| rubund/gnuais | GPL-2.0-or-later (hdr) | yes | C | stale | Old | none | Skip |

Verdict: **gaps.** The most useful additions are a better demodulator (several sampling phases, or MLSE as in
AIS-catcher/xng) and the missing types. Type 9 (SAR aircraft) and type 14 (safety text, including AIS-SART "SART ACTIVE")
matter most for safety. MMSI 970/972/974 should be tagged as SART/MOB/EPIRB. ASM met/hydro (6/8, DAC 1 FI 31) and an NMEA
UDP output come next.

**Since then:** message types 6–27 and the inland data are ported from ship162 (MIT), DAC 1 FI 31 met/hydro from gpsd's
document (BSD-2, its `sample.aivdm` is the test fixture), several bit-clock phases run side by side, type 14 shows as
"AIS-SART active", and the `!AIVDM` sentences go to a chart plotter over UDP (`crates/sdr-app/src/ui/nmea.rs`). MLSE
and SART/MOB/EPIRB tagging by MMSI are open.

### dsc — Digital Selective Calling
Our decoder: VHF ch 70 (1200 Bd AFSK) and MF/HF (100 Bd), DX/RX copies, format, category, MMSI, nature of distress,
position and telecommands. The code's own `shortcut:` note says a symbol lost in both copies drops the call: there is no
repair through the ECC. The preset list has only 156.525 MHz and 2187.5 kHz. HF DSC (4207.5, 6312, 8414.5, 12577 and
16804.5 kHz) is missing. I found no test on a real recording.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| blackwellj/vhf-dsc | MIT (API) | yes | Python | active | Single-file decoder with JSON output | **`samples/`: 5 real off-air VHF calls (all-ships, distress relay, distress ack, 2 individual) + noise, 52–208 KB WAV, MIT** | **Use as our first real test** |
| airframesio/xng `xng-mode-dsc` | MIT OR Apache-2.0 | yes | Rust | active | ECC repair, DX/RX diversity, relays/acks, area calls | `bench/data/dsc_vhf_24000.cs8` (from the samples above), vendored | Port the ECC repair |
| f4exb/sdrangel `demoddsc` | GPL-3.0 (API) | yes | C++ | active | DSC demod with expansion messages, map | none | Reference only |
| tomastnc/vhf-dsc-decoder | Unlicense (API) | yes | Python | active | VHF ch 70 decoder | unknown | Reference only |
| alemassimo/TAOSW.DSC_Decoder | MIT (API) | yes | C# | active | DSC library | unknown | Reference only |

YaDD is closed freeware, so it was not considered.
Verdict: **unverified on air.** Run the 5 MIT WAVs as tests. Then port the ECC repair from xng, and add HF DSC presets
(no new code needed).

### navtex — NAVTEX (SITOR-B)
Our decoder: SITOR-B 100 Bd and 170 Hz with DX/RX time diversity, the M.540 `ZCZC B1B2B3B4 … NNNN` format, and type
names. Presets exist for 518, 490 **and** 4209.5 kHz, so 490/4209.5 support is not missing. Sync needs the phasing signal at
the start of each transmission, so a message that is already in progress, or one after a deep fade, is lost. I found no
test on a real recording.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| w1hkj/fldigi (NAVTEX/SITOR-B modem) | GPL-3.0 (API) | yes | C++ | stale (GitHub mirror; development is on SourceForge) | Syncs in the middle of a message on valid 4-of-7 characters, resyncs after fades, coast-station table | none | **Port mid-message sync/resync** |
| fventuri/navtex | GPL-3.0 (API) | yes | C++ | slow | fldigi's NAVTEX as a standalone library | unknown | Port source if fldigi is awkward |
| airframesio/xng `xng-mode-navtex` | MIT OR Apache-2.0 | yes | Rust | active | 4-of-7 + FEC-B, narrow DDC | `navtex_62500.cs16`, SDRplay's official `navtex.zip` IQ demo (USCG, 518 kHz), 74 MB, no license stated | **Run ours on the SDRplay demo IQ** |
| f4exb/sdrangel `demodnavtex` | GPL-3.0 (API) | yes | C++ | active | NAVTEX demod | none | Reference only |
| on1arf/py-navtexdec | GPL-3.0 (API) | yes | Python | stale | Simple decoder | unknown | Skip |

Verdict: **unverified on air.** Test on the SDRplay NAVTEX IQ. Port fldigi's mid-message sync, so that a receiver started
mid-slot or after a fade still decodes.

### stdc — Inmarsat STD-C EGC
Our decoder: BPSK 1200 sym/s, Costas, Gardner, UW sync, deinterleave, K=7 Viterbi (hard decision, a `shortcut:`),
descramble (seed 0x80 and UW `07EACDDA4E2F28C2`, which match what xng confirmed on air), packet walk, EGC 0xB1/0xB2,
multi-frame join. Addressed traffic is skipped on purpose. Areas are not drawn on the map. **No real capture has been
decoded from start to end yet.**

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| airframesio/xng `xng-mode-stdc` | MIT OR Apache-2.0 (PROVENANCE: facts from inmarsatc/SatDump/Scytale-C, code rewritten from scratch) | yes | Rust | active | RRC matched filter, UW BER per frame, mid-frame polarity recovery, **EGC area decode (rectangular/circular/NAVAREA/coastal → coordinates)**, ITA2 presentation, LES/ocean-region names, frame number → UTC, bulletin board | **`tests/data/stdc_egc_14s.i16`, 1.3 MB, slice of sigidwiki `Inmarsat-C_TDM_EGC_IQ.zip` (CC BY-SA, AOR-E)** | **Validate on the sigidwiki capture; port the area decode** so areas can go on the map |
| alphafox02/inmarsat-sniffer | GPL-3.0 (API) | yes | C | active | STD-C EGC and Aero from one capture, up to 27 channels | none | Reference only |
| cropinghigh/inmarsatc (+ stdcdec) | GPL-3.0 (API; README: based on Scytale-C, GPL-3) | yes | C++ | stale | Full packet decoders (`decode_*`), LES tables | none | Source of the LES/service tables |
| Scytale-C (microp11) | GPL-3 per inmarsatc README; only `scytalec-binaries` is still on GitHub | n/a | C# | stale | Original | none | Skip (no source) |
| f4exb/sdrangel `demodinmarsat` | GPL-3.0 (API) | yes | C++ | active | STD-C demod with EGC/map | none | Reference only |

Verdict: **unverified on air.** Run on sigidwiki's `Inmarsat-C_TDM_EGC_IQ.zip` (CC BY-SA, so keep it out of the repo
unless that license is accepted for test data). Add soft-decision Viterbi and port xng's area-to-coordinates decode.

**Since then:** circle and rectangle area broadcasts are decoded and go on the map (`stdc/src/egc.rs`; the rectangle
extent's unit is unverified), and xng's off-air slice is a golden test (it holds a frame but no EGC message). The
Viterbi is still hard-decision.

### sonde — Radiosondes (type coverage only)
Our decoder: RS41 (full), RS92 (serial only), DFM-06/09/17 (+PS-15), M10/M20, iMet-4 and iMet-54. There is no PTU for
DFM/M10/M20 and no RS92 position (both in TODO).

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Types they decode that we do not | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| projecthorus/radiosonde_auto_rx | GPL-3.0 (API + README) | yes | C/Python | active | **RS92 position + PTU**, LMS6-400/1680, Meisei iMS-100/RS-11G, **Meteo-Radiy MRZ-H1**, Meteosis MTS01, Changfeng CF-06, Changwang GTH-6, **Meteolabor SRS-C50**; DFM/M10/M20 temperature/humidity | Decoder performance samples (RS41 N3920808 used by xng), no license stated | Port the PTU code for DFM/M10/M20 |
| rs1729/RS | GPL-3.0 (API; already in THIRD_PARTY.md) | yes | C | active | `rs92mod` + `nav_gps_vel.c` (RS92 GPS solution), `lms6Xmod`, `mk2a` (LMS6-1680), `meisei100mod`, `mp3h1mod` (MRZ/MP3-H1), `mts01mod`, `cf06ht03mod` (CF-06AH/HT03G/GTH3), `c34` (SRS-C34/C50), `weathex` (WxR-301D), `dropsonde` (RD94), iMet-1-AB | none | **Port MRZ-H1 + SRS-C50 + LMS6 next** |
| airframesio/xng `xng-mode-sonde` | MIT OR Apache-2.0 | yes | Rust | active | LMS6, LMS6-1680, MRZ-H1, MTS01, Meisei, CF-06, SRS, WxR, **RS92 with GPS solver (`rs92/gps.rs`)**, XDATA (ozone), PTU | `sonde_96k.cf32` RS41, 88 MB release asset | **Port RS92 position from xng (Rust, MIT)** |

Verdict: **gaps (types).** For Denmark: RS92 position (rare now), MRZ-H1/MP3-H1 (Russia/Belarus launches that can drift
into the Baltic), SRS-C50 (Switzerland) and DFM/M10/M20 PTU are the useful ones. LMS6/Meisei/CF-06/GTH-6/WxR are for other
regions. RS92 position also fits the GNSS solver planned in `docs/specs/gnss.md`.

**Since then:** RS92 position (xng's GPS solver, MIT, with an almanac or RINEX file the user downloads), DFM/M10/M20
measurements (zilog80, GPL-3.0), Meisei iMS-100/RS-11G, Meteolabor SRS-C50, Meteo-Radiy MRZ and Horus Binary are
decoded (`plugins/channels/sonde`). Still open: RS92 PTU, LMS6, MTS01, CF-06, GTH-6, WxR.

---

### Missing decoders in this area

The NAVTEX presets for 490 and 4209.5 kHz already exist, so they are not missing. The HF DSC presets are missing, but that
needs only config.

| Signal | Band | Best open-source source (license) | Effort S/M/L | Value H/M/L | RTL-SDR can receive? | Notes / EXCLUDED reason |
|---|---|---|---|---|---|---|
| Mode S EHS / Comm-B (BDS 4,0/5,0/6,0) | 1090 MHz | pyModeS (GPL-3.0), xng (MIT/Apache) | S | H | yes | **Done** (`adsb/src/modes.rs`). Not a new decoder: an extension of `adsb`. Required in Europe, so most Danish traffic sends it (selected altitude, IAS/Mach, heading, roll) |
| ACARS application layer (ADS-C, CPDLC, MIAM) | VHF/VDL2/HF/satcom | libacars (MIT) | M | H | yes | **Partly done:** ADS-C basic reports. Extends `acars`. ADS-C gives positions over oceans. CPDLC content falls under the same "do not publish" caution as ACARS |
| HFDL (HF ACARS) | 2.9–22 MHz | dumphfdl (GPL-3.0), xng (MIT/Apache) | L | H | with direct sampling/upconverter (HackRF from 1 MHz) | **Done** (`acars/src/hfdl.rs`). ARINC 635, M-PSK 300–1800 bit/s. Squitters, aircraft positions, ACARS. Shannon/Reykjavik ground stations reach DK well. Best with several channels at once |
| Inmarsat Aero (P-channel 600/1200/10500) | 1545–1547 MHz | JAERO (MIT, slow), xng (MIT/Apache), DecAero (GPL-3.0, Rust) | M–L | H | yes (same patch + LNA as STD-C) | **Done** (`acars/src/aero.rs`). ACARS/ADS-C over satellite. Fits the existing STD-C front end. C-channel voice (AMBE) is **EXCLUDED**: private cockpit calls, the same scope rule as STD-C addressed traffic. The encrypted correction carriers are EXCLUDED |
| COSPAS-SARSAT 406 MHz beacons (ELT/EPIRB/PLB, 1st + 2nd gen) | 406.0–406.1 MHz | moricef/dec406 (MIT), xng (MIT/Apache) | M | M | yes | **Done**, both generations (`plugins/channels/sarsat`). Beacon ID, country, position. Real alerts are rare. Real bursts: sigidwiki `Epirbsignal.zip`, dec406's F4MLV SGB recordings (MIT repo). Next to the sonde band |
| VOR bearing / ILS DDM + Morse ident | 108–118 MHz (GS 329–335) | SDRangel `demodvor`/`demodils` (GPL-3.0), martinber/vor-python-decoder (MIT, stale), asgaut/dumpils (MIT, stale), xng navaid (MIT/Apache) | S–M | M | yes | **Done** (`plugins/channels/vor`). Radial from the station. Fun with the map. TLeconte/vortrack is GPL-2.0-only (LICENSE file, no header): **not** usable |
| SELCAL | HF aero (Shanwick) + VHF AM | SDRangel `demodselcal` (GPL-3.0), techn0mad/selcald (BSD-3, active) | S | L | VHF yes; HF needs direct sampling | **Done** (`tones/src/selcal.rs`). Two simultaneous tone pairs from 16 tones. Reuse `crates/sdr-dsp/src/selcall.rs` Goertzel style. Already in TODO |
| AIS ASM / VDES ASM channels | 161.950/162.050 MHz + types 6/8 | pyais (MIT), libais (Apache-2.0), xng `vdes` (MIT/Apache) | S (types 6/8) / M (VDES) | M / L | yes | **Partly done:** types 6/8 and DAC 1 FI 31 met/hydro; VDES open. Met/hydro and area notices from coast stations. VDES has few transmitters so far |
| AIS long-range (type 27 on ch 75/76) | 156.775/156.825 MHz | xng (MIT/Apache) | S | L | yes | Mostly for satellites. Ground reception is rare. We already parse type 27 |
| Iridium (ring alerts, IBC, ACARS over SBD) | 1616–1626.5 MHz | gr-iridium (GPL-3.0-or-later, hdr), iridium-toolkit (BSD-2, README), xng (MIT/Apache) | L | M | yes, partly (2.4 MHz of the 10.5 MHz band; patch + LNA) | **Partly done:** ring alerts (`plugins/channels/iridium`). Satellite positions and ACARS only. Voice, pager/SMS, GSM IMSI/TMSI and IP data are **EXCLUDED**: private personal communications, and xng's credential recovery must never be ported |
| DME / TACAN pulse pairs + ident | 962–1213 MHz | xng (MIT/Apache) | M | L | yes | Pair rate and Morse ident |
| Mode A/C (SSR replies) | 1090 MHz | dump1090-fa (GPL-2.0-or-later) | S | L | yes | Squawk and altitude from old transponders, without an address |
| Mode S uplink | 1030 MHz | pyModeS `uplink` (GPL-3.0) | S | L | yes | Radar interrogations and TCAS |
| ADS-L (EASA SRD860) | 868.2/868.4/869.525 MHz | xng (MIT/Apache, synthetic only) | M | M | yes | Gliders and GA in Europe. It uses the published standard's own XXTEA step, not a user secret: check against the "own keys only" rule before porting |
| FLARM | 868 MHz | none open (OGN's receiver is a closed binary) | — | — | — | **EXCLUDED**: proprietary scrambled protocol, no user key |
| UAT 978 MHz (ADS-B + FIS-B) | 978 MHz | flightaware/dump978 (BSD-2, active; `sample-data.txt.gz`), xng (MIT/Apache) | M | L | yes | **Done** (`adsb/src/uat.rs`, `fisb.rs`). US only: no UAT in Europe |
| ATIS / VOLMET / airband voice | 118–137 MHz, HF | — | — | — | — | Voice: skipped as briefed (the existing AM receiver covers listening) |
| NAVDAT (500 kHz OFDM, NAVTEX successor) | 500 kHz / HF | none found | — | L | with direct sampling | Few stations yet. No open decoder found |

Not relevant here: multimon-ng (GPL-2.0-or-later, hdr) has no aviation/marine modes. KiwiSDR extensions (HFDL, NAVTEX,
Loran-C) were not checked for license, because the API gave none.

## Group B: digital voice and professional radio

How licences were checked: `gh api repos/<o>/<r>/license` for the repository, then the header of at least one
source file (more where the project mixes licences). "Maintained" is the last push to the repository: active is
under 1 year, slow is 1 to 3 years, stale is over 3 years.

Licence facts that matter most for this group:

- **MMDVMHost is mixed, file by file.** GitHub reports GPL-2.0. I read the header of all 61 DMR, NXDN, P25, YSF,
  D-Star and FEC `.cpp` files. Most say "either version 2 … or (at your option) any later version" (OK to port).
  These say "version 2 of the License" only and must NOT be ported: `DMRSlot.cpp`, `DMRData.cpp`,
  `DMRControl.cpp`, `DMRTA.cpp`, `DMRTrellis.cpp`, `NXDNControl.cpp`, `YSFControl.cpp`, `YSFPayload.cpp`,
  `P25Trellis.cpp`, `DStarControl.cpp`. `Golay24128.cpp` has no clear grant, so treat it as NO.
- **The ACELP tables carry ETSI rights.** The TETRA ACELP code in mbelib-neo and in JMBE (SDRTrunk) is transcribed
  from the ETSI EN 300 395 reference C. dsd-neo's own `legal/status.md` lists the ETSI data rights as unresolved.
  GopherTrunk (Apache-2.0) says its ACELP is clean-room and bit-exact against the ETSI reference.
- **dsd-neo is GPL-3.0-or-later, with flagged exceptions.** `legal/status.md` flags `src/protocol/edacs/edacs-bch3.c`
  as non-commercial (NO) and the mbelib-neo ETSI tables as unresolved.
- **dsd-fme says ISC, but its provenance is mixed.** The COPYRIGHT file covers it with ISC, except `dstar_header.c/h`,
  `fcs.h` and `descramble.h`, which are GPL-2.0-only. Several files say they are "reworked from Boatbod OP25"
  (GPL-3.0-or-later), so treat ported code as GPL-3.0. It also contains decryption code (EXCLUDED).

---

### digital — DMR, dPMR, NXDN, P25 phase 1/2, YSF, D-Star, M17 (with trunking follow)

Our decoder:
- DMR Tier II covers both slots, CACH and Short LC, slot type, BPTC and RS headers, embedded LC (talker alias in all
  four formats, GPS), CSBK and MBC, data headers, short data, rate ½ and ¾ packet data with IP/UDP, LRRP/TMS/NMEA,
  and Tier III, Cap+, Con+ and XPT trunking.
- It also covers dPMR, NXDN48/96 (Type-C control channel and Type-D), P25 phase 1 with TSBK trunking, P25 phase 2
  traffic, YSF, D-Star with slow data and D-PRS, and M17 with packets and Codec 2. Software AMBE/IMBE runs in
  `crates/sdr-vocoder`.
- **None of it has been checked on a real recording.** All tests are synthetic, and the repository has no capture
  files. The P25 Hamming, Golay and trellis tables were "written from memory" (shortcut in `p25.rs`). Many vendor
  fields are marked [U].

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| MMDVMHost (g4klx/MMDVMHost) | GPL-2.0 repo; per-file headers: most or-later, 10 files GPL-2.0-only (see top) | Per file | C++ | active | BER per call (`AMBEFEC.cpp`, or-later); RSSI min/max/avg per call (`RSSIInterpolator.cpp`); CSBK names: Call Alert 0x1F, Alert Ack 0x20, Radio Check 0x24, Emergency 0x27, MAINT 0x2A, ACKU 0x21 (`DMRCSBK.cpp/.h`, or-later); GPS position error; preamble data/voice flag and blocks-to-follow; NXDN UDCH data (`NXDNUDCH.cpp`, or-later); P25 Golay/Hamming/RS tables to check ours against (`P25Utils.cpp`, `P25Data.cpp`, or-later) | none | Port the BER and CSBK names, and the NXDN UDCH. Check our P25 tables against `P25Data.cpp`. See the Pi-Star section |
| MMDVM firmware (g4klx/MMDVM) | GPL-2.0 repo; `DMRSlotRX.cpp` header "or (at your option) any later version" | YES | C++ | active | Sync correlator with centre/threshold averaging from sync symbols; RRC matched filters | none | Ideas for our 4-FSK front end |
| Pi-Star dashboard (AndyTaylorTweet/Pi-Star_DV_Dash) | no LICENSE file in the repo root; GitHub reports none | NO | PHP | active | Last-heard UI (see below) | none | UI ideas only, no code |
| DSD-FME (lwvmobile/dsd-fme) | COPYRIGHT: ISC + GPL-2.0-only D-Star files; mixed provenance (see top) | Mostly (not the D-Star header files) | C | active | DMR rate-1 data (`dmr_block.c`); vendor talker alias for DMR and P25 (`dsd_alias.c`); YSF data/GPS; X2-TDMA; EDACS; decryption (EXCLUDED) | none in repo; example channel CSVs | Read rate-1 data and the vendor alias formats |
| dsd-neo (arancormonk/dsd-neo) | COPYRIGHT: GPL-3.0-or-later; `legal/status.md` flags EDACS BCH3 (non-commercial) and the ETSI ACELP tables | YES, except the flagged files | C | active | Capacity Max; P25 LSM/CQPSK simulcast; P25 phase 2 control channel; TETRA TMO+DMO; CTCSS/DCS | **`tests/fixtures/iq/`: about 100 small cu8 IQ files at 48 kHz with JSON sidecars:** `dmr_voice.iq` 192 kB, `dmr_t3_cc.iq` 192 kB, `dmr_t3_ras_cc.iq`, `dmr_bs_weak.iq` 516 kB, `dpmr.iq` 960 kB, `dstar.iq` 384 kB, `nxdn48.iq` 576 kB, `nxdn96.iq` 192 kB, `p25p1_c4fm_cc.iq`/`_vc.iq`, `p25p1_cqpsk_*.iq`, `p25p2_cc.iq` 192 kB, `ysf.iq` 576 kB, `m17.iq` 413 kB, `m17_lsf_offair.iq`. GPL-3.0 (repo). Files named `_synth` are synthetic; the others are not labelled real or synthetic, except the `p25p1_c4fm_cc_gt_*` real-air files (Apache-2.0, from GopherTrunk) | **Use these fixtures as our first real-signal tests.** Read the Capacity Max and LSM code |
| DSD (szechyjs/dsd) | COPYRIGHT: ISC; `dstar_header`/`fcs`/`descramble` GPL-2.0-only | Mostly | C/C++ | slow | Nothing we lack | none | None |
| mbelib (szechyjs) / mbelib-neo (arancormonk) | mbelib ISC (COPYRIGHT); mbelib-neo `SPDX: GPL-2.0-or-later` in `src/core/mbelib.c`; ETSI ACELP tables unresolved | YES (not the ACELP tables) | C | stale / active | AMBE+2 and IMBE synthesis fixes in -neo | unit tests | Compare our vocoder audio with -neo (our vectors were made with it) |
| OP25 (boatbod/op25) | no repo licence; file headers "version 3, or (at your option) any later" (`p25p2_tdma.cc`, `dmr_slot.cc`, `tk_smartnet.py`) | YES | C++/Python | active | P25 phase 2 proven on air; CQPSK/LSM demodulator; Motorola/Harris TSBKs (MFID ≠ 0, which we skip); Smartnet; DMR Con+ | none | Port the phase 2 and MFID TSBK parsing |
| SDRTrunk (DSheirer/sdrtrunk) | GPL-3.0 repo; header "version 3 … or (at your option) any later version" | YES | Java | active | P25 PDU data, LRRP and SNDCP (we decode no P25 data packets); P25 Motorola/Harris talker alias and GPS; YSF data/GPS; NXDN data; MPT1327, LTR, EDACS, Type II, FleetSync, MDC1200, Tait 1200 | none | Port the P25 PDU and alias decoding |
| trunk-recorder (robotastic) | GPL-3.0 (LICENSE; no file headers, so any GPL-3 version) | YES | C++ | active | Smartnet; P25 recorder built on OP25 | none | None (use OP25) |
| GopherTrunk (MattCheramie/GopherTrunk) | Apache-2.0 (LICENSE); THIRD_PARTY says clean-room code plus mbelib ISC tables | YES | Go | active | DMR incl. Capacity Max, P25 1/2, NXDN, dPMR Mode 3 trunking, D-Star, YSF, Type II, EDACS, LTR, MPT1327, TETRA; Go IMBE/AMBE+2 | `cmd/gophertrunk/testdata/`: `dmr-directmode-446500-keyup-48k.cs16` 346 kB and `-ptt2-48k.cs16` 326 kB (real air, documented), `dmr-t3-cc.cfile` 499 kB, `dmr-voice-term.cfile` 538 kB, `mmr-s9-cc.cfile` 419 kB and `mmr-city-cc.cfile` 576 kB (real P25 control channel); `samples/mmr-s9-offchannel-*.u8` 20 MB. All Apache-2.0 | **Use the real DMR simplex and P25 recordings.** The permissive licence is the safest to port from, but quality is uneven (it is fast-moving and its own docs say some paths are not yet decoding off air) |
| m17-cxx-demod (mobilinkd) | GPL-3.0 (LICENSE, no headers) | YES | C++ | slow | Nothing we lack | none | None |
| libm17 (M17-Project) | README: `SPDX GPL-2.0-or-later` | YES | C | active | Reference M17 framing (puncturing, interleaver, LSF CRC) | unit tests | Cross-check M17 against it |
| codec2 (drowe67) | LGPL-2.1 ("version 2.1" in `src/codec2.c`; LGPL §3 allows converting to GPL v2 or later) | YES (via §3) | C | active | Reference for our `codec2.rs` | raw test files in repo | Cross-check 3200/1600 output |
| DSDcc (f4exb) | header "GPL … version 3 of the License, or" | YES | C++ | slow | Nothing beyond DSD-FME | none | None |
| waveshark (v0l) | GPL-3.0 (gh) | YES | Rust | active | Rust DMR, TETRA, M17 and POCSAG; its `tea` decryption feature is EXCLUDED | not checked | Look at it as Rust prior art |

Verdict: **unverified on air.**
1. First run the dsd-neo and GopherTrunk real IQ fixtures through every protocol. P25 tables "from memory" and
   vendor [U] fields are the biggest risk.
2. Then port the MMDVMHost per-call BER and the missing CSBK names, and SDRTrunk's P25 PDU and talker alias.
3. After that come Capacity Max, DMR rate-1 data and NXDN UDCH data.

**Since then:** MMDVMHost's call alert, radio check, emergency, ACKU and MAINT CSBKs, SDRTrunk's Capacity Max CSBK
names, vendor voice LCs, DMR rate 1 and confirmed data, the LRRP and LIP layouts, a bit error rate per call and YSF GPS
sentences (YSFGateway `GPS.cpp`) are in, and the P25 tables match SDRTrunk's (test `tables_match_sdrtrunk`). The
ignored test `real_recording` (`plugins/channels/dmr/src/tests.rs`) runs any recording through the channel; P25 phase 1
control and voice channels recorded off air decode with it. MPT1327 is decoded too. Still open: NXDN UDCH data, RSSI
per call, the GPS position error, Capacity Max beyond CSBK names, and the dsd-neo and GopherTrunk fixtures as tests.

#### DMR and Pi-Star (MMDVMHost, MMDVM firmware, Pi-Star dashboard)

Pi-Star is a Raspberry Pi image built around **MMDVMHost**, with the **MMDVM firmware** doing the demodulation on
the modem board. DMRGateway, YSFGateway, DAPNET/POCSAG transmit and all network linking are hotspot/gateway features
and are **EXCLUDED** (RustSDR is receive-first; its only transmit path is the HackRF learning gate in TRANSMISSION.md). What follows is the receive side only.

**What MMDVMHost decodes from RF, compared with ours (per its `DMRSlot.cpp` log lines and `DMRDefines.h`):**

| Item | MMDVMHost | RustSDR | Port? |
|---|---|---|---|
| Slot type, Golay(20,8) | yes (`DMRSlotType.cpp`, or-later) | yes | no |
| BPTC(196,96) headers, RS(12,9) LC CRC with masks | yes (`BPTC19696.cpp`, `RS129.cpp`, or-later) | yes; RS only checks, no erasure decoding (shortcut) | maybe RS erasure decoding |
| QR(16,7) EMB, embedded LC (5-bit checksum) | yes (`QR1676.cpp`, `DMREmbeddedData.cpp`, or-later) | yes | no |
| Voice LC header, terminator, late entry from embedded LC | yes | yes | no |
| Talker alias (header + 3 blocks, 7-bit/ISO-8/UTF-8/UTF-16) | yes (`DMRTA.cpp`, **GPL-2.0-only**) | yes, all four formats | no |
| GPS Info LC | lat/lon plus position-error text | lat/lon only; position error dropped | small: show the error |
| Short LC / CACH | builds it for TX only | decodes it (TACT, SLC, Tier III/Cap+) | no, ours is ahead |
| CSBK | names UU_V_REQ, UU_ANS_RSP, preamble (data/voice + blocks to follow), NACK, **Call Alert, Call Alert Ack, Radio Check req/ack, Call Emergency, ACKU, MAINT**; grants only to send them | all of these now (ported from MMDVMHost), plus the trunking and Capacity Max ones | done |
| Data header | DPF, blocks; payload only forwarded | full: UDT, short data, rate ½/¾, confirmed, IP/UDP, LRRP, TMS, NMEA | no, ours is ahead |
| Rate 1 data (DT 10) | defined, forwarded | decoded (layout from SDRTrunk) | done |
| Rate ¾ trellis | `DMRTrellis.cpp` (**GPL-2.0-only**) | yes (own) | no |
| PI header (privacy) | passes it on | flags encrypted, but does not show the algorithm or key ID | small: show ALG and KID like P25 phase 2 (metadata, never a key) |
| **BER per call** | yes: AMBE FEC regenerated and corrected bits counted (`AMBEFEC.cpp`, or-later); "end of voice transmission … 3.2 seconds, BER: 0.4%" | yes: `ber` on voice events, summed per call from the vocoder's error counts | done |
| **RSSI per call** | min/max/avg dBm via a calibration table | no per-call level | **yes, S** (channel power at call end) |
| Radio ID → callsign/name | DMRIds.dat (RadioID) | yes (RadioID download, Directory, DSD+ import) | no |
| D-Star slow data (text, DPRS/GPS) | yes (`DStarSlowData.cpp`, or-later) | yes | no |
| YSF FICH / GPS in DT frames | FICH yes; GPS is in YSFGateway `GPS.cpp` (or-later) | FICH and GPS (ported from YSFGateway `GPS.cpp`); Data FR not decoded | done for GPS |
| NXDN data (UDCH) | yes (`NXDNUDCH.cpp`, or-later) | not decoded (shortcut) | yes |
| P25 HDU/LDU/TSDU FEC | yes (`P25Data.cpp`, `P25Utils.cpp`, or-later) | yes; the tables match SDRTrunk's (test `tables_match_sdrtrunk`) | done |
| M17 | removed from current MMDVMHost | yes | no |

The MMDVM firmware's receive DSP (`DMRSlotRX.cpp`, GPL-2.0-or-later) uses an RRC matched filter, sync correlation
with a threshold, and centre/threshold averaged over recent sync words. It is worth comparing with our `Levels`
estimate on the weak fixture (`dmr_bs_weak.iq`).

**Dashboard ideas worth copying (UI only; no licence, so no code):**
- **Last-heard list**, one row per transmission, with columns Time, Mode, Callsign/ID, Target (talkgroup or
  reflector), Source (RF/Net), Duration (s), Loss, BER. We already merge events into one row per call. We should add
  **Duration and BER as columns**. Loss is a network figure, so skip it.
- **A live row while the call is on air:** a red cell "TX 12+ sec" counting up, replaced by the final duration when
  the call ends.
- **Colour-coded BER:** green for 0–1.9 %, amber for 2–4.9 %, red for 5 % and above. This is a quick
  signal-quality hint for antenna and ppm problems.
- **"Local RF activity" table** with BER and RSSI per call.
- **Callsign as a link** to a lookup page, and "GPS" as a link when the station sent a position. RustSDR should keep
  this offline: open our own map at the position, and take names only from the user-downloaded RadioID list.
- **Status panel** with the per-slot state (TS1/TS2 idle or active and its talkgroup), the colour code and the
  frequency. A small two-lamp slot indicator on the digital card would fit.

---

### tetra — TETRA (TMO downlink)

Our decoder: π/4-DQPSK modem, coding chain, SYNC/SYSINFO, MAC-RESOURCE, CMCE call setup/grant/release, SDS text,
status and LIP, and ACELP. **Every table is a self-consistent placeholder.** The spec says it "will not decode a real
cell". There is no AACH, no stealing and no MAC-FRAG/END, and the ACELP is simplified. Tested only on the demo cell.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| osmo-tetra (osmocom/osmo-tetra) | AGPL-3.0 (gh); `src/tetra_upper_mac.c` "Affero … version 3 … or any later" | YES (same licence as ours) | C | active | Real clause values: training sequences, scrambler, RCPC puncturing, interleaver, CRC, AACH/RM(30,14), MAC PDU maps, MAC-FRAG/END | none | **Port the PHY, lower MAC and coding tables directly**, replacing every [verify] placeholder |
| osmo-tetra-sq5bpf | AGPL-3.0 (gh) | YES | C | slow | SDS/LIP extras, D-CONNECT, telive feed | none | Read for the CMCE/SDS field maps |
| telive (sq5bpf/telive) | GPL-3.0 (gh); `telive.c` "Licensed under GPLv3" | YES | C | active | UI for calls, SDS and location | `testfile.acelp` 41 kB "Hello Tetra" ACELP frames (GPL-3.0) | Use `testfile.acelp` as the ACELP test |
| tetra-kit (m4w0lf/tetra-kit; original upstream not found) | GPL-3.0 (gh LICENSE) | YES | C++ | slow | Layered stack, JSON reports | none | Ideas only |
| dsd-neo TETRA (`src/protocol/tetra`) | GPL-3.0-or-later (COPYRIGHT) | YES | C | active | TMO and DMO, SDS charsets, calls, CQPSK demodulator | `tetra_call_real_air_72k.iq` 936 kB, `tetra_cc_marginal_real_air_144k.iq` 1.15 MB, `tetra_scbs_real_air_50k.cs16` 300 kB (real, Apache-2.0, MCC 250 MNC 13 CC 0x2C expected), many synthetic BSCH files; `tests/fixtures/tetra/acelp/hello_tetra.codec` (expected ETSI decoder bits for the telive file) | **Use these as tests** |
| SDRTrunk TETRA + JMBE ACELP | GPL-3.0-or-later (headers); JMBE ACELP says "bit exact transcription of the ETSI reference" | Code yes; ETSI rights unclear | Java | active | Full TETRA, ACELP and AMR speech | none | Read the MAC/CMCE parts; avoid copying the ACELP |
| GopherTrunk TETRA | Apache-2.0 | YES | Go | active | TMO, experimental DMO, clean-room ACELP checked bit-exact against ETSI (vectors not committed) | `tetra-scbs-cc.cs16` 300 kB (real) | **Best ACELP source**, given the permissive licence and clean-room claim |

Verdict: **gaps, and not able to decode a real cell.** Top port: osmo-tetra's PHY, lower MAC and coding tables
(same AGPL licence). Then validate on dsd-neo's real-air IQ. ACELP comes from GopherTrunk or from the EN 300 395-2
tables, checked with telive's "Hello Tetra" frames. The old spec rule "must not read the GPL projects" is outdated
since the licence change in commit a3265ee.

**Since then:** the real EN 300 392-2 burst layouts, scrambling, RCPC coding, interleaving, CRC and AACH are ported from
osmo-tetra, so real cells decode, and SDS and LIP follow dsd-neo (`plugins/channels/tetra`). Still open: MAC-FRAG/END
reassembly and real ACELP speech (the tables are still simplified).

---

### pager — POCSAG / FLEX

Our decoder: POCSAG at 512, 1200 and 2400 in parallel, either polarity, with BCH correction of 2 bits. FLEX at
1600/2, 3200/2, 3200/4 and 6400/4 is "our best reading of public descriptions". In FLEX, long addresses are skipped,
the FIW/BIW/vector checksums are not verified, and the message headers are guessed. Neither format has been checked
on a real network.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| multimon-ng (EliasOenal) | GPL-2.0 repo; headers: `pocsag.c`, `demod_gsc.c`, `demod_mpt1327.c`, `fms.c` "version 2 … or any later"; `demod_flex.c`, `demod_flex_next.c` "version 3, or any later"; `bch.c` Unlicense | YES | C | active | FLEX long addresses, groups, fragments, verified checksums (`demod_flex_next.c`); POCSAG numeric/alpha content guess; GSC; MPT1327; FMS | `test/samples/`: `POCSAG_sample_-_512/1200/2400_bps.flac` 169/97/62 kB, `FLEX_1600_2fsk_P2000_proef_alarm.flac` 1.9 MB (real Dutch P2000), `gsc_capture.flac` 1.26 MB, `gsc_iq_capture.flac` 4.7 MB; FLEX unit tests `test_flex_next.c`. No licence stated for the samples | **Port FLEX from `demod_flex_next.c`; test on these samples** |
| SDRTrunk pager | GPL-3.0-or-later (header) | YES | Java | active | POCSAG + FLEX with capcode identifier/filter | none | Ideas for capcode filtering |
| GopherTrunk pager | Apache-2.0 | YES | Go | active | FLEX long addresses and multi-frame messages | not checked | Second source |
| dl1com/flex | GPL-3.0 (gh) | YES | Rust | slow | FLEX **encoder** | none | Use it to make FLEX test vectors |
| PDW | closed freeware | NO | — | — | FLEX/ERMES/GSC | — | None |
| pdw-rs (bjzq888) | no licence | NO | Rust | active | Chase-2 soft-decision BCH(31,21) | — | Idea only: soft decisions to recover weak words |

Verdict: **gaps.** POCSAG is probably fine; FLEX is unverified. Top port: multimon-ng `demod_flex_next.c`, checked on
its real P2000 FLEX recording and three POCSAG recordings. A smaller gain: a numeric/alpha content guess for POCSAG
networks that misuse the function bits.

**Since then:** FLEX is ported from multimon-ng `demod_flex_next.c` (long addresses, fragments, K and signature checks),
and GSC pagers are decoded (`plugins/channels/pager`).

---

### tones — CTCSS / DCS / DTMF / selcall

Our decoder: DTMF strings and 5-tone selcall (CCIR, ZVEI1/2/3, PZVEI, DZVEI, EEA, EIA) in `plugins/channels/tones`.
CTCSS (50 tones) and DCS (Golay 23,12) live in the NFM radio channel (`sdr-dsp/tone.rs`). Only synthetic tests.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| multimon-ng | GPL-2.0-or-later (headers of `selcall.c`, `demod_dtmf.c`, `demod_dualtone.c`, `fms.c`) | YES | C | active | DUALTONE (German TR-BOS siren activation); FMS (German BOS status telegrams); same selcall set as ours | no tone samples | Port FMS and DUALTONE if wanted (see the missing-decoders table) |
| SDRTrunk | GPL-3.0-or-later | YES | Java | active | MDC1200, FleetSync II, Tait 1200, LJ1200 (FFSK data bursts on analog channels) | none | Port MDC1200 and FleetSync |
| GopherTrunk | Apache-2.0 | YES | Go | active | MDC1200, FleetSync, two-tone sequential fire paging (`internal/voice/toneout`) | not checked | Permissive source for MDC1200 and two-tone |
| dsd-neo | GPL-3.0-or-later | YES | C | active | CTCSS/DCS squelch | `nfm_ctcss_real.iq` 576 kB (real), `nfm_ctcss_synth_*.iq`, `nfm_dcs_synth_023i/023n/noisy.iq` 192 kB each | Use as CTCSS/DCS tests |
| fsync-mdc1200-decode (russinnes; Kaufman's mdc code) | `mdc_decode.c`: "version 2 of the GNU GPL" only | NO | C | stale | MDC1200, FleetSync | none | None |

Verdict: **complete for what it claims, but untested on air.** The top addition is an FFSK 1200 data modem with
MDC1200 and FleetSync (from SDRTrunk or GopherTrunk). The same modem also serves MPT1327.

**Since then:** MDC1200 and FleetSync (from Newspicel/sdrmm, AGPL-3.0) share one FFSK modem (`crates/sdr-dsp/src/ffsk.rs`)
with MPT1327 and end-of-train; two-tone sequential paging and aviation SELCAL are in `plugins/channels/tones`.

---

### dect — DECT base stations (metadata only)

Our decoder: GFSK burst detection, S-field sync, A-field with R-CRC, NT/QT/MT tails (identity as a per-session code,
GAP, capabilities, encryption control), and slot/carrier map. B-field, CT, handset IDs and voice are left out on
purpose. Only synthetic GFSK tests; never seen a real base.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| re-DECTed (znuh) | bare GPL-2.0 LICENSE; `SDR/dectrcv.c` has no header (GPL-2 §9 would allow any version, but unclear) | Unclear, treat as NO | Python/C | slow | A-field sniffer to Wireshark via dummy0; notes that **RTL-SDR with an E4000 tuner reaches DECT** | none | Facts only. Fix our docs: an E4000 dongle can tune to 1.88 GHz |
| gr-dect2 (pavelyazev) | GPL-3.0 (gh) | YES | C++ | slow | Voice (G.726) decode: EXCLUDED | none | None |
| dectmon (soluga/dectmon) | GPL-2.0 (gh, COPYING); needs linux-dect hardware | Unclear | C | stale | Full NWK layer (dialled numbers): EXCLUDED | none | None |

Verdict: **unverified on air, and nothing to port within our scope.** The top action is to record one real base
(HackRF) and confirm the A-field parsing. No open DECT recordings were found.

---

### Missing decoders in this area

| Signal | Band | Best open-source source (license) | Effort S/M/L | Value H/M/L | RTL-SDR can receive? | Notes / EXCLUDED reason |
|---|---|---|---|---|---|---|
| MDC1200 / FleetSync II / Tait 1200 (FFSK ID bursts) | VHF/UHF analog business channels | SDRTrunk (GPL-3.0+), GopherTrunk (Apache-2.0) | S | M | yes | **Done** for MDC1200 and FleetSync (Tait 1200 open). One shared 1200 Bd FFSK modem; shows unit IDs, emergency, status on analog channels |
| MPT1327 trunking | VHF/UHF (e.g. 160–170, 410–430 MHz) | multimon-ng `demod_mpt1327.c` (GPL-2.0+, with 44 kB unit tests), SDRTrunk (GPL-3.0+), GopherTrunk (Apache-2.0) | S–M | M | yes | **Done** (`dmr/src/mpt1327.rs`). Same FFSK modem; still used in parts of Europe, Asia and Australia; control channel plus analog voice follow |
| DMR Capacity Max | 400–470 MHz | dsd-neo (GPL-3.0+), GopherTrunk (Apache-2.0) | M | M | yes | **Partly done:** CSBK names only. Already listed as "not covered" in `docs/specs/trunking.md`; used by European utilities and ports |
| TETRA DMO (direct mode) | 380–400 MHz | dsd-neo (GPL-3.0+), GopherTrunk (Apache-2.0, experimental) | M | L | yes | Needs a working TMO first; mostly encrypted in DK |
| FMS (German BOS status) | 4 m / 2 m BOS | multimon-ng `fms.c` (GPL-2.0+) | S | L | yes | Mostly replaced by TETRA; heard near the German border |
| TR-BOS DUALTONE (siren alarm) | 4 m / 2 m BOS | multimon-ng `demod_dualtone.c` (GPL-2.0+) | S | L | yes | Small add to `tones` |
| Two-tone sequential paging (Quick Call II etc.) | VHF fire paging (US) | GopherTrunk `toneout` (Apache-2.0) | S | L | yes | **Done** (`tones/src/twotone.rs`). Small add to `tones` |
| More selcall sets (CCITT, EURO, NATEL, VDEW, MODAT) | VHF/UHF | tone tables from public descriptions; none in multimon-ng | S | L | yes | Table rows in `sdr-dsp/selcall.rs` |
| Golay / GSC pager | VHF/UHF (US legacy) | multimon-ng `demod_gsc.c` (GPL-2.0+) | S | L | yes | **Done** (`pager/src/gsc.rs`). Real captures in multimon-ng `test/samples/gsc_*.flac` |
| EAS / SAME | 162.40–162.55 MHz NOAA (US/Canada) | **sameold (Apache-2.0, Rust crate)**, multimon-ng `demod_eas.c` (GPL-2.0+) | S | L (H for US users) | yes | Not on air in DK; a Rust crate exists |
| Motorola Type II / SmartZone | 800/900 MHz (US) | OP25 `tk_smartnet.py` (GPL-3.0+), SDRTrunk, GopherTrunk (Apache-2.0) | M | L | yes | No such systems in DK |
| EDACS | 800 MHz (US) | SDRTrunk (GPL-3.0+), GopherTrunk (Apache-2.0) | M | L | yes | **Done** (`dmr/src/edacs.rs`, ported from sdrmm). Avoid dsd-neo `edacs-bch3.c` (non-commercial). ProVoice voice is **EXCLUDED** (proprietary codec) |
| LTR / LTR-Net / Passport | 450–512, 800 MHz (US) | SDRTrunk (GPL-3.0+), GopherTrunk (Apache-2.0) | S–M | L | yes | Sub-audible 300 Bd data |
| dPMR Mode 3 trunking | 446 MHz / business UHF | GopherTrunk (Apache-2.0) | M | L | yes | Rare |
| X2-TDMA | UHF (legacy) | DSD-FME `x2tdma_*.c` (ISC header) | S | L | yes | Obsolete DMR predecessor |
| P25 LSM/CQPSK simulcast, H-D8PSK phase 2 | 700/800 MHz (US) | OP25 (GPL-3.0+), dsd-neo fixtures `p25p1_cqpsk_*.iq` | M | L | yes | No P25 in DK; for US users |
| Tetrapol | 70–80 / 380–400 MHz (FR, CZ, ES, CH) | tetrapol-kit (bare GPL-2.0; Parnoud's GPL-3.0 relicense is doubtful) | L | L | yes | Licence unclear, so facts only; mostly encrypted, so control channel metadata only |
| ERMES pager | 169.4–169.8 MHz | none found | — | L | yes | **EXCLUDED:** no open-source decoder, networks shut down |
| ProVoice (EDACS digital voice) | 800 MHz | — | — | — | yes | **EXCLUDED:** proprietary vocoder |
| Hotspot/gateway features (DMRGateway, YSFGateway, DAPNET TX, network linking) | — | MMDVMHost family | — | — | — | **EXCLUDED:** RustSDR is no hotspot or gateway; its only transmit path is the HackRF learning gate |
| TETRA/DMR/P25 decryption (dsd-fme/dsd-neo crypt-*, waveshark `tea`, MidnightBlue TETRA_crypto) | — | — | — | — | — | **EXCLUDED:** decryption without the user's own key |

## Group C: ISM and IoT

How projects were checked: licenses with `gh api repos/<o>/<r>/license` (the GitHub SPDX id), plus the LICENSE file and one
source-file header wherever the SPDX id was GPL-2.0, NOASSERTION or none. "Maintained" comes from `pushed_at`, checked
against today. Nothing was cloned. RustSDR facts come from the code in this worktree (plugins/channels/ism,
plugins/channels/packets, plugins/channels/lora, crates/sdr-remoteid), from docs/decoders/*.md, docs/specs/*.md and
TODO.md.

---

### ism — 433 / 868 / 315 MHz devices (plugins/channels/ism)
Our decoder: an OOK/FSK pulse front end. It has 13 full decoders: newkaku, arc, pt2262, ev1527, ht6p20, kambrook, bosch,
tr009, dooya_v4, conrad_pool, alecto_v3 (the Fine Offset WH2-style CRC-8 sensor), rolling_code (KeeLoq-style, ID only)
and "renkforce" (in fact the 36-bit Nexus-style thermo-hygro sensor). There are 75 more identify-only families (pulse
count and timing, no fields), a generic NRZ/Manchester FSK frame analyser (fsk.rs), and 33 TPMS decoders (32 names, 2
more identify-only) built from rtl_433's tpms_*.c, with the sensor ID hashed. Real on-air checks: the 36-bit sensor
(two sensors heard, values in the tests). TPMS has only reference payloads from rtl_433 comments; tpms.md lists "no real
capture yet" as an open question.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| merbanan/rtl_433 | GPL-2.0-or-later (SPDX says GPL-2.0; headers of acurite.c and lacrosse_tx141x.c say "or (at your option) any later version") | yes | C | active | 395 protocols in 345 device files (see below): weather stations, 868 MHz FSK sensors, alarms, energy monitors, meters, Somfy RTS, FS20, EnOcean, X10, Insteon, flex decoder, 92 flex conf files | via rtl_433_tests | **Port.** Main source; already used for TPMS (KNOWLEDGE.md cites it) |
| merbanan/rtl_433_tests | **none** (no LICENSE, README says nothing) | no (data: test locally only, never bundle) | cu8 + json | active | 3,786 recordings (.cu8/.cs16/...), most with expected `.json` output, in 370 device folders | repo size about 1.23 GB (GitHub size 1,287,477 KB), 9,271 files | Fetch only the folders needed (`gh api` contents / raw URLs) and use them as local regression tests. Do not commit them. |
| RFD-FHEM/RFFHEM (SIGNALduino) | GPL-3.0 (SPDX) | yes | Perl | active | about 160 protocol entries in SD_Protocols/Data.pm, strong on German devices (Bresser, TFA, Hideki, Somfy, Funkbus, ...) | t/…/test_protocolData.json (decoded examples) | Second opinion for EU devices that rtl_433 lacks |
| pilight/pilight | GPL-3.0 (SPDX) | yes | C | slow | 433 MHz switch/sensor protocols; many of our identify-only names (arctech, Alecto, ...) | unit tests with pulse strings | Read only where rtl_433 lacks a family |
| jopohl/urh | GPL-3.0 (SPDX) | yes | Python | slow | interactive protocol reverse engineering, not a decoder DB | sample .complex files | Ideas only (UI for unknown bursts) |
| sui77/rc-switch | none (no LICENSE) | no | C++ | slow | PT2262/EV1527 timings (we already have them) | – | Skip |

**rtl_433 compared with RustSDR**

- rtl_433 README: 395 listed protocol numbers (up to [401], 6 numbers retired), 50 of them off by default (*). They come
  from 345 files in src/devices/. Rough split (by keyword, hand-corrected): weather / thermo-hygro / rain / wind about 140;
  remotes, switches, doorbells, blinds, gates about 42; TPMS 40; alarm (door, PIR, smoke, leak) 35; car keys and car
  remotes 29; utility meters 27; BBQ and meat thermometers 25; pool, soil and tank 23; energy monitors 18; thermostats 10.
- RustSDR fully decodes about 13 of the non-TPMS ones (KAKU/Nexa [15][51][96], Intertechno-style arc [14], EV1527 [30],
  HT680 [46], Nexus [19], Fine Offset WH2-like [18], TFA/Conrad pool [56], KeeLoq ID [131]; kambrook, bosch and dooya are
  not in rtl_433). For TPMS it decodes or identifies all of rtl_433's 40 entries except one. **It decodes about 13 of rtl_433's 355 non-TPMS protocols.**
- TPMS still missing: Schrader motorcycle RDC3 [321], which tpms.md lists as an open question. Jansite TY02S [123], iMars
  T240 [354] and TY468 [355] are identify-only on purpose, because the reference has no usable check. Jeep goes through
  tpms_citroen, and Nissan/MRXNIS315G3 through tpms_schrader_smd3ma4. TPMS is essentially complete. What it lacks is
  real captures.

Missing from RustSDR, grouped, most common in Europe first (my rating from retail presence in DE/NL/Nordics/UK/FR):

| Rank | Kind | rtl_433 decoders to port (file) | Band | Why common in Europe |
|---|---|---|---|---|
| 1 | 868 MHz FSK weather sensors | lacrosse_tx35.c (TX29IT/TX35/TFA 30.3155/30.3159, "IT+"), bresser_5in1/6in1/7in1.c, fineoffset_wh1080.c (FSK), fineoffset.c WH24/WH25/WH32/WH65, ambientweather_wh31e.c (WH31E/WH40), fineoffset_ws80/ws85/ws90.c | 868.3 | TFA Dostmann, Bresser, Ecowitt/Froggit sell in every DE/NL/DK shop; one 17.24 kbps FSK front end covers most of them |
| 2 | Cheap 433 MHz thermo-hygro sensors | prologue.c, rubicson.c, nexus.c variants, infactory.c, tfa_30_3221.c, auriol_*.c (Lidl), hideki.c (TFA Cresta/Bresser), oregon_scientific.c (v2.1/v3), lacrosse_tx141x.c, thermopro_*.c, emos_e6016.c, solight_te44.c | 433.92 | Lidl/Aldi/Clas Ohlson/Jula/Biltema stations; Oregon is the classic legacy station |
| 3 | Remotes, switches, blinds | somfy_rts.c (fixed address and button only), funkbus.c, silvercrest.c, waveman.c, blyss.c, lightwave_rf.c, brennenstuhl_rcs_2044.c, elero.c, deltadore_x3d.c, somfy_iohc.c (header only), nice_flor_s.c (serial only), elro_db286a.c, quhwa.c, markisol.c, rojaflex.c, power_smart.c | 433.42 / 433.92 / 868 | Somfy is the biggest blind brand in FR/BE/DE; Funkbus (Gira/Jung), Elero and X3D are regional; most of these sit in our identify-only list today |
| 4 | Alarm, smoke, door, PIR | cavius.c (Danish smoke/heat/water), visonic_powercode.c, yale_hsa.c, risco_agility.c, paradox_magellan.c, olympia_protect.c, chuango.c, kerui.c, gs558.c, honeywell_wdb*.c (ActivLink doorbell), generic_motion.c, govee*.c | 433 / 868 | Cavius is sold in DK/Nordics; Visonic, Risco, Paradox, Yale and Olympia are the common EU alarm systems |
| 5 | Energy monitors | ikea_sparsnas.c (Nordics; payload keyed by the user's own sensor ID), efergy_*.c, current_cost.c, emontx.c, esic_emt7110.c, ec3k.c (Voltcraft), revolt_*.c, geo_minim.c, eco_eye.c, marlec_solar.c, rfxmeter (RFXPwr) | 433 / 868 | UK (Efergy, CurrentCost, OWL, GEO), DE (Voltcraft, Revolt, EMT7110), Nordics (Sparsnäs) |
| 6 | Soil, pool, leak, tank | fineoffset_wh51.c, fineoffset_wh52.c, fineoffset_wh55.c, bresser_garden.c, rainpoint*.c, homelead_hg9901.c, tfa_marbella.c, rubicson_pool_48942.c, baldr_*.c, oil_*.c / watchman / kingspan | 433 / 868 | Ecowitt WH51 is very common; pool thermometers sell well in Nordic summer houses |
| 7 | Thermostats / heating | danfoss.c (Danfoss CFR, DK), honeywell_cm921.c, eberle_instat.c, vaillant_vrt340f.c, watts_*.c | 868 | Danfoss in DK; Honeywell evohome in UK/NL |
| 8 | Utility meters (non-wM-Bus) | apator_metra_erm30.c, apator_metra_eitn30.c (PL), radian.c (FR water), arad_ms_meter.c, baylan.c, flowis.c; wM-Bus modes R and F in m_bus.c | 433 / 868 | Poland, France and Turkey; most others (ERT, Neptune, Badger, Gridstream, Silver Spring, Mueller) are North American |
| 9 | BBQ / kitchen | thermopro_tp*.c, inkbird_ith20r.c, maverick_*.c, tfa_14_1504.c | 433 | Sold everywhere but used briefly |
| 10 | Car keys | honda/ford/opel_mokka, KeeLoq HCS200/300/361/362, Security+ | 315 / 433 | Mostly 315 MHz US. **Only fixed fields (serial, button) may be shown**, as our rolling_code does now. No hop-code storage, no replay, no code-recovery features: anything aimed at rolling codes is EXCLUDED |
| – | US-only | ERT SCM/SCM+/IDM, Neptune R900, X10 RF/security, Insteon, Interlogix, DSC, SimpliSafe, Acurite (mostly) | 315 / 345 / 915 | Low value in Europe |

Verdict: **gaps**. Port next: rtl_433's 868 MHz FSK weather family (LaCrosse IT+, Bresser 5/6/7-in-1, Fine Offset/Ecowitt
WH1080/WH24/WH25/WH31/WS80/WS90). Then Oregon, Hideki, Prologue/Rubicson/TFA/Auriol on 433, then decode (not just
identify) Somfy RTS, Funkbus, Silvercrest, Blyss and LightwaveRF from rtl_433. Use the rtl_433_tests .cu8 + .json pairs
as local, uncommitted regression input for every port. The same set would give TPMS its first real captures.

**Since then:** most of ranks 1–10 are decoded, ported from rtl_433 and listed in THIRD_PARTY.md: the 868 MHz FSK and
433 MHz weather families, remotes and blinds (Somfy RTS shows address and button only), alarm sensors (Cavius,
Visonic, Yale, Risco), energy monitors (Sparsnäs, Efergy, CurrentCost, OWL, ec3k, EMT7110), meters, thermostats (Danfoss,
Vaillant, Honeywell CM921), EnOcean ERP1, FS20, Insteon and car-key fixed fields (`plugins/channels/ism/src/*.rs`). URH's
captures are golden tests. Still open: field layouts for the remaining identify-only families, Paradox, Baylan, and the
generic flex decoder.

---

### zwave — Z-Wave (plugins/channels/packets/src/zwave*.rs)
Our decoder: G.9959 R1 (9.6k Manchester), R2 (40k) and R3 (100k GFSK), all three receivers at once. It decodes
singlecast, multicast, ack and routed frames, a large command-class decoder (zwave_cc.rs, about 4,200 lines), and S0/S2
decryption with keys the user enters (zwave_sec.rs). Checked on one real R1 recording (home C42EE6CA,
`recorded_r1_frame_round_trip`). R2/R3 were only tested on synthetic frames.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| zwave-js/zwave-js | MIT (SPDX) | yes | TypeScript | active | Full CC definitions with versions; device config DB (manufacturer/product ID to model name, parameter names) | huge unit-test suite with CC byte strings | Check zwave_cc.rs against its CC tests. Offer the device DB as a download on request (third-party data rule), not bundled |
| Z-Wave-Alliance/z-wave-zniffer-specs | BSD-3-Clause (SPDX) | yes | spec | active | ZLF trace file format, serial Zniffer protocol | – | Optional: export frames as .zlf for Zniffer / zwave-js tools |
| Z-Wave-Alliance/z-wave-pc-controller | BSD-3-Clause (SPDX) | yes | C# | active | controller tool, not a sniffer | – | Skip |
| baol/waving-z | GPL-3.0-or-later (no LICENSE file; wavingz.cpp header "either version 3 … or any later") | yes | C++ | stale | R1/R2 SDR demod only | test/ folder | Nothing to port (we already go further) |

Verdict: **unverified on air** for R2/R3 and S2, otherwise complete for EU 868. Top action: check zwave_cc.rs against
zwave-js's CC tests. After that, Z-Wave Long Range headers (TODO.md lists it). LR is a US 912/920 MHz O-QPSK
DSSS mode; Silicon Labs SDKs also list an EU LR region, but I did not confirm its channels.

---

### wmbus — Wireless M-Bus meters (plugins/channels/packets/src/wmbus*.rs)
Our decoder: modes T1, C1 (frame A and B) on 868.95 MHz and S1 on 868.3 MHz. It handles the data link layer, ELL, AFL,
TPL, the full EN 13757-3 record walker, and AES modes 5/7/ELL-CTR with the user's own keys. Manufacturer CIs
(0xA0–0xB7) and VIF 0xFF data are shown raw. One real water-meter frame (ELL + AFL, encrypted) is in the tests. Nothing
else from the air is recorded.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| wmbusmeters/wmbusmeters | GPL-3.0 (SPDX) | yes | C++ | active | 143 XMQ drivers (drivers/src/*.xmq) + 8 native drivers: per-maker formats (Kamstrup compact frames with format signature, Techem/Qundis/ista HCA and water proprietary payloads, Apator, Sontex, Diehl), N1a–f mode support (via dongles) | Every XMQ driver has `test{}` telegram → JSON pairs; tests/ (259 files) | **Port:** use the driver telegrams as test vectors for records.rs, and port the compact-frame and proprietary-payload decoders. Diehl IZAR "PRIOS" descrambling uses one fixed key for every meter of that maker: EXCLUDED (PURPOSE.md) |
| xaelsouth/rtl-wmbus | BSD-2-Clause (GitHub shows none; rtl_wmbus.c header is BSD-2) | yes | C | active | Run-length C1 picker, PPF channeliser; T1/C1/S1 only (same modes as ours) | samples/: 4 .cu8 files, about 20 MB in total (868.95 MHz T1/C1 at 1.6 MS/s, one at 868.625 MHz); no separate license | **Fetch the samples** as the first real T1/C1 regression test |
| rtl_433 m_bus.c | GPL-2.0-or-later (see ism) | yes | C | active | Modes R2 (868.33, 4.8k) and F (433.82, 2.4k) in addition to C/T/S | rtl_433_tests m-bus folders | Port R and F if cheap (low value) |
| bemasher/rtlamr | AGPL-3.0 (SPDX) | yes | Go | active | ERT SCM, SCM+, IDM, NetIDM, R900, R900BCD (North American 900 MHz meters) | none in repo | See missing decoders; low value in Europe |

Verdict: **gaps**. Port wmbusmeters' per-maker payload decoding (Kamstrup compact frames, Techem/Qundis) and its
driver test telegrams. Test the PHY on rtl-wmbus's samples. Mode N (169 MHz) is missing (see the missing-decoders table).

**Since then:** modes R2, F2 and N (except the 4-GFSK channel g) and Itron/Sappel RADIAN walk-by meters are decoded
(`packets/src/wmbus.rs`). The per-maker payloads (Kamstrup compact frames, Techem, Qundis) are still open.

---

### ble_adv — Bluetooth LE advertising (plugins/channels/packets/src/ble.rs)
Our decoder: 1 Mbit/s LE advertising on channels 37/38/39 (de-whitening for all three, CRC-24), legacy PDUs. It shows
name, company, services, iBeacon and Eddystone, and puts addresses behind a per-session hash. Remote ID is also
extracted. Coded PHY, 2M and extended adverts (AUX_*) are missing. Per-model sensor values (BTHome, Xiaomi, Govee,
Ruuvi) are missing too (TODO.md). The uncommitted OS-Bluetooth classifier (adapters/bluetooth/src/classify.rs) already
knows Find My, Fast Pair, SmartTag and Tile. Synthetic tests only.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| Bluetooth-Devices/bthome-ble | MIT (SPDX) | yes | Python | active | BTHome v1/v2 (UUID 0xFCD2) full object table; encrypted v2 only with the user's bindkey | tests with payloads | **Port** (small, and an open standard) |
| Bluetooth-Devices/xiaomi-ble, govee-ble, inkbird-ble, thermopro-ble | Apache-2.0 / Apache-2.0 / MIT / MIT (SPDX) | yes | Python | active | MiBeacon (decrypt only with the user's bindkey), Govee, Inkbird, ThermoPro advert formats | tests with payloads | Port after BTHome |
| pvvx/ATC_MiThermometer | MIT (NOASSERTION; LICENSE text is MIT) | yes | C | active | custom firmware advert formats (very common re-flashed Xiaomi LYWSD03MMC) | – | Port the pvvx/ATC formats |
| seemoo-lab/AirGuard | Apache-2.0 (SPDX) | yes | Kotlin | active | Tracker detection rules (AirTag, Find My, Tile, SmartTag, Chipolo, Google FMDN), "following" heuristics | – | Check classify.rs against it |
| furiousMAC/continuity | GPL-2.0-or-later (SPDX GPL-2.0; dissector headers say GPL-2.0-or-later) | yes | C (Wireshark) | active | Apple Continuity message types | pcaps in repo | Ideas only (privacy-sensitive) |
| JiaoXianjun/BTLE | Apache-2.0 (SPDX) | yes | C | active | HackRF btle_rx, all v4.0 ADV/DATA PDUs, channel-hop tracking; no coded PHY | – | Little to port |
| Amarprojunior125/airwatch | MIT (LICENSE text; SPDX NOASSERTION) | yes | Python | active | Passive attack rules: BLE popup spam by vendor family, payload replay across addresses, address churn, iBeacon clones; Wi-Fi deauthentication and flood rules, evil twin and downgrade against a baseline | tests with built frames | Port the rules (TODO.md § 10) |
| nccgroup/Sniffle | GPL-3.0 (SPDX) | yes | Python + TI fw | slow | Extended-advert parsing (ADV_EXT_IND, AUX chains), coded PHY (done by TI radio hardware) | pcaps | Use its host-side PDU parsing as a reference for AUX_ADV_IND |
| mikeryan/ice9-bluetooth-sniffer | **GPL-2.0-only** (LICENSE GPL-2.0; src/protocol/bluetooth.c header has no "or later") | **no** | C | active | wideband all-channel channeliser | – | Do not port; ideas from public papers only |
| greatscottgadgets/libbtbb | GPL-2.0-or-later (header lib/src/bluetooth_packet.c) | yes | C | active | LE + BR packet library | – | See BT Classic below |

Verdict: **gaps**. Top port: per-model advert values (BTHome first, then other per-model tables). After that, LE extended
adverts plus coded PHY, built from the Core Spec. That also covers long-range Remote ID.

**Since then:** advert values are decoded for BTHome v1/v2, Xiaomi MiBeacon, the ATC/PVVX firmware, Govee, Inkbird,
SwitchBot, RuuviTag, Aranet, Qingping and many more (`packets/src/ble_sensors*.rs`); encrypted ones only with the
owner's key. Extended adverts and coded PHY are still open.

---

### remote_id — drones (crates/sdr-remoteid, ble.rs, adapters/wifi)
Our decoder: ASTM F3411-19/-22a and ASD-STAN EN 4709-002 message types, versions 0–2, packs, and the BLE legacy-advert
framing over SDR. OS Bluetooth (incl. BT5 long range) and Wi-Fi beacon/NAN come in through a monitor-mode adapter. Two
identifiers in the code are still marked "unverified" (KNOWLEDGE.md: Wi-Fi beacon vendor type). Synthetic tests only.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| opendroneid/opendroneid-core-c | Apache-2.0 (SPDX) | yes | C | active | Reference encoder/decoder. Confirms: Wi-Fi beacon vendor element OUI FA:0B:BC **type 0x0D** (libopendroneid/wifi.c line 516), NAN OUI 50:6F:9A type 0x13. Adds the French "signalement électronique" beacon (OUI 6A:5C:35, frdid_*) and China GB 46750 (libopendroneidcn/, a different wire format) | test/ (unit tests, beacon test, simulator) | **Close the shortcut** (vendor type confirmed), then port the test frames. French and Chinese formats are optional |
| opendroneid/receiver-android | Apache-2.0 (SPDX) | yes | Java | active | BT5 long-range / extended advert handling, NAN parsing in a real receiver | – | Reference for ext-advert Remote ID |
| RUB-SysSec/DroneSecurity | AGPL-3.0 (SPDX) | yes | Python | stale | DJI DroneID (OcuSync) demod and decode, from the NDSS paper | sample captures in repo (repo about 6.9 MB) | Port source for DJI DroneID (TODO already plans an opt-in version). Newer DJI links may differ |
| proto17/dji_droneid | MIT (SPDX) | yes | MATLAB / C++ | slow | DJI DroneID detection, ZC sequences, turbo decode | sample files | Second reference |

Verdict: **unverified on air**, otherwise complete for ASTM/EN. Top action: use opendroneid-core-c (Apache-2.0) to confirm
the vendor type 0x0D and remove the shortcut comment. Then add extended-advert / coded-PHY reception and, opt-in, DJI
DroneID from DroneSecurity (AGPL-3.0).

**Since then:** DJI DroneID is decoded, opt-in (`packets/src/droneid.rs`, checked on DroneSecurity's recordings). The Wi-Fi
vendor type is still a `shortcut:` in `crates/sdr-remoteid/src/lib.rs`.

---

### zigbee — IEEE 802.15.4 / Zigbee (plugins/channels/packets/src/zigbee.rs)
Our decoder: 2.4 GHz O-QPSK as MSK, the MAC header, and the Zigbee NWK/APS headers. Clusters are named when the NWK layer
is unencrypted; encrypted frames are marked. 64-bit addresses are hashed. No decryption. Synthetic tests only.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| bastibl/gr-ieee802-15-4 | GPL-3.0 (SPDX) | yes | C++ | stale | CSS PHY, Rime stack, Wireshark pipe. Same O-QPSK as ours | examples/*.grc only | Nothing to port |
| riverloopsec/killerbee | BSD-3-Clause (LICENSE.txt has 3 clauses; SPDX NOASSERTION) | yes | Python / C | stale | Needs USB hardware. Zigbee NWK/APS decryption (zigbee_crypt, AES-CCM*), scapy dissectors | sample/ pcaps | Optional: NWK decryption **only with a network key the user enters** (like Z-Wave/wM-Bus). Decrypting with the well-known default Trust Center link key is EXCLUDED |
| wireshark/wireshark | GPL-2.0-or-later (SPDX headers of packet-zbee-zcl.c and packet-thread.c) | yes | C | active | Full ZCL/ZDP cluster and attribute tables, 6LoWPAN, Thread MLE, WirelessHART, ISA100 dissectors | sample captures on the Wireshark wiki (separate) | **Port** ZCL attribute decoding and 6LoWPAN/Thread headers |
| Koenkk/zigbee-herdsman | MIT (SPDX) | yes | TypeScript | active | Complete ZCL cluster/attribute definitions incl. maker clusters | tests | Easiest source for cluster tables |
| zigpy/zigpy | GPL-3.0 (SPDX) | yes | Python | active | ZCL definitions | tests | Alternative |
| openthread/openthread | BSD-3-Clause (SPDX) | yes | C++ | active | Thread MAC/MLE frame formats | – | Reference for Thread/Matter headers |

Verdict: **unverified on air**. Top port: ZCL attribute values from zigbee-herdsman (MIT) or Wireshark, so unencrypted
reports show values, plus 6LoWPAN/Thread header recognition (Matter-over-Thread presence is on TODO). Sub-GHz 868 MHz
BPSK Zigbee is rare in Europe (low).

**Since then:** 802.15.4-2015 frame version 2 headers, Thread (MAC security and MLE with the network key the user entered,
6LoWPAN, CoAP, Matter by port; `packets/src/thread.rs`) and the Wi-SUN SUN-FSK PHY (`packets/src/wisun.rs`) are in. ZCL
attribute values are still not decoded.

---

### lora — LoRa, Meshtastic, MeshCore (plugins/channels/lora)
Our decoder: LoRa PHY at one sample per chip, with presets per SF/BW/sync, explicit header, LDRO, and drift correction.
Meshtastic: text, position, nodeinfo and telemetry (ports 1/3/4/67) with user-entered channel keys. MeshCore: advert, group
text and path labels (other types named but not opened). Sync 0x34 (LoRaWAN) frames are listed raw. Commit history
says a real off-crystal transmitter was decoded. No recording is in the repo.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| tapparelj/gr-lora_sdr (EPFL) | GPL-3.0 (SPDX; KNOWLEDGE.md already cites its report) | yes | C++ | active | Soft-decision decoding, implicit-header mode, STO/CFO sync that works at low SNR | data/ and examples | **Port** soft-decision Hamming/deinterleave (gain at the sensitivity limit) and implicit header |
| rpp0/gr-lora | GPL-3.0-or-later (lib/decoder_impl.cc header) | yes | C++ | stale | older RX | rpp0/gr-lora-samples: GPL-3.0, about 324 KB repo, .cfile captures stored as Git LFS pointers (134 B each) | Use the samples as test vectors if LFS still serves them |
| jkadbear/LoRaPHY | MIT (SPDX) | yes | MATLAB | stale | Clean reference RX/TX | – | Reference only |
| meshtastic/firmware + meshtastic/protobufs | GPL-3.0 (SPDX, both) | yes | C++ / proto | active | Port numbers we skip: 5 ROUTING, 7 compressed text, 8 WAYPOINT, 34 PAXCOUNTER, 65 store-and-forward, 70 TRACEROUTE, 71 NEIGHBORINFO, 73 MAP_REPORT, other telemetry variants (power, air quality) | proto test data | **Port** traceroute, neighbor info, waypoint, map report and the other telemetry variants. PKI direct messages stay opaque |
| meshcore-dev/MeshCore | MIT (SPDX) | yes | C++ | active | TRACE (per-hop SNR), PATH, grp_data, control payloads | – | Small additions: TRACE SNRs, advert signature check |
| anthonykirby/lora-packet | MIT (SPDX) | yes | TypeScript | active | LoRaWAN 1.0.x MHDR/FHDR/FPort parser, join frames | tests | **Port** a LoRaWAN header parser (hash DevAddr/DevEUI) |
| TheThingsNetwork/lorawan-stack | Apache-2.0 (SPDX) | yes | Go | active | EU868 band plan, MAC commands | tests | Reference for MAC commands |
| Lora-net/LoRaMac-node | BSD-3-Clause (LICENSE "Revised BSD"; SPDX NOASSERTION) | yes | C | archived | reference LoRaWAN stack | – | Reference only |
| richonguzman/LoRa_APRS_iGate / _Tracker | GPL-3.0 (SPDX) | yes | C++ | active | LoRa APRS framing (`<\xff\x01` + TNC2 text) | – | See missing decoders |
| markqvist/Reticulum | "Reticulum License" (NOASSERTION, custom) | **no** | Python | active | – | – | Skip |

Verdict: **gaps** (small). Top port: gr-lora_sdr's soft-decision decoding. Then the extra Meshtastic port numbers from the
protobufs, and LoRaWAN header parsing. LoRaWAN EU868 needs SF7–12 on 8 channels at once, so it needs multi-SF detection
(L).

**Since then:** LoRa APRS frames become `aprs` events. Soft decisions, the extra Meshtastic port numbers and a LoRaWAN header
parser are still open.

---

### Missing decoders in this area

| Signal | Band | Best open-source source (license) | Effort S/M/L | Value H/M/L | RTL-SDR can receive? | Notes / EXCLUDED reason |
|---|---|---|---|---|---|---|
| 868 MHz FSK weather sensors (LaCrosse IT+, Bresser 5/6/7-in-1, Fine Offset/Ecowitt) | 868.3 MHz | rtl_433 lacrosse_tx35.c, bresser_*.c, fineoffset*.c (GPL-2.0-or-later) | S each, M for the set | H | yes | **Done.** Our fsk.rs already finds the frames; only the field layouts are missing |
| LoRa APRS | 433.775 MHz | richonguzman/LoRa_APRS_* (GPL-3.0) for framing; our own aprs plugin for TNC2 | S | H | yes | **Done.** SF12 BW125 CR4/5 sync 0x12: one more LoRa preset, then the existing APRS parser. Very active in EU |
| Somfy RTS (full decode) | 433.42 MHz | rtl_433 somfy_rts.c (GPL-2.0-or-later) | S | H | yes | **Done** (`ism/src/blinds.rs`). Show the fixed address and button only, never the rolling counter |
| Oregon Scientific v2.1/v3, Hideki, Prologue/Rubicson/TFA/Auriol | 433.92 MHz | rtl_433 oregon_scientific.c, hideki.c, prologue.c, … (GPL-2.0-or-later) | M | H | yes | **Done.** Many cheap EU stations |
| BLE sensor adverts (BTHome, Xiaomi/ATC, Govee, Ruuvi, Inkbird) | 2.4 GHz | bthome-ble (MIT), xiaomi-ble (Apache-2.0) | S–M | H | no (HackRF or OS Bluetooth) | **Done.** Encrypted MiBeacon/BTHome only with the user's own bindkey |
| wM-Bus mode N (169 MHz): Wize, Italian and French gas meters (GRDF Gazpar, Italgas) | 169.4 MHz | EN 13757-4 (textbook); wmbusmeters link layer (GPL-3.0). No SDR source found | M | M (H in FR/IT) | yes | **Done** except the 19.2 kbit/s channel g; checked only against our own transmitter. Mostly encrypted: list meters only, decrypt with the user's key |
| Thread / 6LoWPAN / Matter headers, WirelessHART, ISA100 | 2.4 GHz (802.15.4) | Wireshark dissectors (GPL-2.0-or-later), openthread (BSD-3) | S (PHY exists) | M | no | **Partly done:** Thread, 6LoWPAN and Matter by port (`packets/src/thread.rs`); WirelessHART and ISA100 open. Payloads are encrypted: headers, PAN and hashed addresses only. Presence per network |
| EnOcean ERP1 | 868.3 MHz (ASK 125 kbps) | rtl_433 enocean_erp1.c (GPL-2.0-or-later); EEP profiles from kipe/enocean (MIT, archived) | S–M | M | yes | **Done** (`ism/src/remotes_b.rs`). Battery-free switches and sensors, common in DE/AT offices |
| HomeMatic BidCoS | 868.3 MHz (FSK 10 kbps) | Homegear-HomeMaticBidCoS (GPL-3.0-or-later with exception), RFFHEM/SIGNALduino (GPL-3.0) | M | M (H in DE) | yes | **Done** (`packets/src/homeauto.rs`). Whitening plus a published byte scramble (not a key). AES-signed frames show as signed |
| HomeMatic IP | 868.3 MHz | none open for SDR; Homegear has no HmIP | M | M (DE) | yes | AES-CCM payload: header and addresses only (hashed) |
| FS20 / FHT (ELV) | 868.35 MHz | rtl_433 fs20.c (GPL-2.0-or-later) | S | M (DE) | yes | **Done** (`ism/src/remotes_b.rs`). Older German home automation |
| Cavius / Visonic / Yale / Risco / Paradox alarm sensors | 433 / 868 MHz | rtl_433 cavius.c, visonic_powercode.c, yale_hsa.c, risco_agility.c, paradox_magellan.c (GPL-2.0-or-later) | S each | M | yes | **Done** except Paradox (`ism/src/alarms.rs`). Private home status: show as such, no logging by default |
| Energy monitors (Sparsnäs, Efergy, CurrentCost, OWL, ec3k, EMT7110) | 433 / 868 MHz | rtl_433 ikea_sparsnas.c, efergy_*.c, current_cost.c, ec3k.c, esic_emt7110.c (GPL-2.0-or-later) | S each | M | yes | **Done** (`ism/src/energy.rs`). Sparsnäs payload needs the sensor's own ID: user enters it. OWL is on TODO |
| Apator / RADIAN / Arad / Baylan meters | 433 / 868 MHz | rtl_433 apator_metra_*.c, radian.c, … (GPL-2.0-or-later) | S each | M (PL, FR) | yes | **Done** except Baylan (Apator and Arad in `ism/src/meters.rs`, RADIAN in `packets/src/wmbus.rs`) |
| KNX-RF | 868.3 MHz (same PHY as wM-Bus S) | thelsing/knx (GPL-3.0), RF part | M | L–M | yes | **Done** (`packets/src/homeauto.rs`). Reuses our S1 receiver; different data link (KNX RF 1.1) |
| DJI DroneID | 2.4 / 5.8 GHz, 10 MHz bursts | RUB-SysSec/DroneSecurity (AGPL-3.0), proto17/dji_droneid (MIT) | L | M | no (HackRF) | **Done**, opt-in (`packets/src/droneid.rs`). Newer DJI links may not carry it in clear |
| BLE extended adverts + coded PHY (also long-range Remote ID) | 2.4 GHz | Bluetooth Core Spec (textbook); Sniffle host parsing (GPL-3.0) | M | M | no | ice9 is GPL-2.0-only: do not use |
| Bluetooth Classic (BR) presence via access codes (LAP) | 2.4 GHz | libbtbb / gr-bluetooth (GPL-2.0-or-later) | M–L | L–M | no | LAP is part of the device address: hashed counts only, no piconet following |
| Sigfox uplink | 868.13 MHz (EU), DBPSK 100 bps | Sigfox public radio specification (doc). Jeija/renard and renard-phy have **no license**: do not port | M | L–M | yes | Device ID, sequence number and payload are clear; the MAC token is shown but not checked |
| LoRaWAN EU868 frames | 867–868.5 MHz, SF7–12 | lora-packet (MIT), TTN lorawan-stack (Apache-2.0) | M–L | M | yes | Needs multi-SF/multi-channel. Payload encrypted: header and FPort only, DevAddr/DevEUI hashed |
| ANT / ANT+ | 2.4 GHz, 1 Mbps GFSK | rtl_433 ant_antplus.c (GPL-2.0-or-later) | S | L | no | **Done** (`packets/src/ant.rs`). Raw pages and the network ID only. Sports sensors |
| 802.11 beacons from the SDR | 2.4 GHz | bastibl/gr-ieee802-11 (GPL-3.0, active) | L | L | no | Wi-Fi monitor-mode adapter already covers this |
| ERT SCM / SCM+ / IDM, Neptune R900 | 902–928 MHz | bemasher/rtlamr (AGPL-3.0), rtl_433 ert_*.c | S | L (North America only) | yes | **Done** (`ism/src/meters.rs`). No EU deployment |
| Insteon, X10 RF | 915 / 310 MHz | rtl_433 insteon.c, x10_rf.c (GPL-2.0-or-later) | S | L | yes | **Done** (`ism/src/remotes.rs`, `remotes_b.rs`). US |
| Generic "flex" decoder (user-defined OOK/FSK rules) | any | rtl_433 flex.c + 92 conf files (GPL-2.0-or-later) | M | M | yes | Lets users add devices without code |
| Car key fixed IDs (Honda, Ford, Security+, HCS361/362) | 315 / 433 MHz | rtl_433 (GPL-2.0-or-later) | S | L | yes | **Done** (`ism/src/carkeys.rs`, `gates.rs`). Fixed serial/button only. Any rolling-code recovery, storage or replay is EXCLUDED |
| Zigbee default-key decryption | 2.4 GHz | (KillerBee) | – | – | – | EXCLUDED: decrypts without the user's own key |
| Diehl IZAR PRIOS descrambling | 868.95 MHz | (wmbusmeters) | – | – | – | EXCLUDED: one fixed key for every meter of that maker (PURPOSE.md) |

## Group D: HF and amateur radio

How the facts were checked:
- **Licenses:** `gh api repos/<o>/<r> --jq .license.spdx_id` ("API"). Where that gave GPL-2.0, NOASSERTION or nothing, I read the LICENSE file or a source header ("hdr").
- **Maintained:** from `pushed_at`. The two non-GitHub projects (fldigi, LinuxALE) were checked on their SourceForge pages.
- **RustSDR facts:** taken from docs/decoders, KNOWLEDGE.md, TODO.md and the code. Every "we lack" was checked with grep over crates/, plugins/, config/ and docs/.
- **Clean-room workflow:** RustSDR already works this way (KNOWLEDGE.md provenance, docs/specs: a spec author reads the source, an implementer writes from the spec). So "port" below means "spec from X, then implement", unless the project is permissive.

Projects that turn up in several sections:
- **mfsk-core** (github.com/jl1nie/mfsk-core): pure Rust, GPL-3.0-only (crates.io metadata and API), active. It ports every WSJT-X mode (FT8, FT4, FST4, FST4W, WSPR, JT9, JT65, Q65, MSK144, JTTY) and benchmarks each one against `jt9` and `wsprd`.
- **sdroxide** (github.com/dividebysandwich/sdroxide): a Rust SDR client, GPL-3.0-or-later (API, Cargo.toml), active. It has the fldigi mode family (PSK, Olivia, Contestia, THOR, DominoEX, MT63, MFSK, FSQ, Hell), WEFAX, SSTV, AX.25 300/1200/9600, PI4, FSK441, RADE and a neural CW decoder.
  - The CW decoder crate `sdroxide-deepcw` is AGPL-3.0-only. Its 15 MB ONNX model has no stated license.
- **digirs** (github.com/johnfking/digirs): Rust, GPL-3.0 (API), active. It covers BPSK/QPSK/PSKR, Olivia/Contestia, MFSK, DominoEX, THOR, IFKP, FSQ, Throb, NAVTEX and AX.25 300/1200. It has no MT63 and no picture modes.
- **Caution on the three above:** all are new, and their quality was not tested here. Treat them as readable references, not as proven implementations.

---

### ft8 — FT8 / FT4
Our decoder: `crates/ft8` decodes FT8 and FT4. It finds candidates with a Costas search, decodes with LDPC belief propagation (three LLR metrics) and checks CRC-14. It runs three passes, subtracting each decoded signal before the next. It unpacks all 77-bit message types and keeps a callsign hash table. It was checked on 4 real ft8_lib recordings: it found 42 of the 47 messages WSJT-X lists. There is no OSD and no a-priori (AP) decoding, and the FT4 start offset has not been checked against a recording.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| WSJT-X (github.com/WSJTX/wsjtx) | GPL-3.0 (API) | yes | Fortran/C++ | active | OSD decoding (`lib/ft8/osd174_91`), AP decoding (uses own call, CQ and the QSO in progress), SuperFox/Fox-Hound, contest-mode handling, decode depth settings | `samples/FT8/210703_133430.wav` (360 KB), `samples/FT4/000000_000002.wav` (145 KB); GPL-3.0 (in repo) | Reference; write a spec for OSD + AP from it. FT4 sample checks our FT4 DT offset |
| mfsk-core (jl1nie/mfsk-core) | GPL-3.0-only (crates.io + API) | yes (GPL-3.0 can be combined with AGPL-3.0) | Rust | active | WSJT-X-equal sensitivity on FT8/FT4 (paired tests against `jt9 -d 3`); finds all 401 of the messages `jt9` finds on ft8_lib's 22 real files; OSD; multi-channel skimmer | Bundles ft8_lib WAVs and the WSJT-X JT9 sample | **Top port**: read its OSD/AP and candidate stage (same language); compare decode counts on the same files |
| ft8_lib (kgoba/ft8_lib) | MIT (API) | yes | C | slow | Nothing algorithmic (BP only, no subtraction); its value is the test corpus | `test/wav/*.wav` + WSJT-X `.txt`: 9 single files + 30 "20m_busy" files, 23.7 MB, MIT | Run **all** of them, not just 4; add a decode-count regression test |
| JTDX (jtdx-project/jtdx) | NOASSERTION, not checked further | ? | Fortran/C++ | slow | Extra FT8 passes, tuned for crowded bands | — | Skip (WSJT-X / mfsk-core cover it) |

Verdict: **gaps.** The top port is OSD + AP decoding, via mfsk-core or WSJT-X. Then measure on the full ft8_lib corpus (target: every message jt9 finds) and check FT4 against the WSJT-X sample.

**Since then:** all 62 ft8_lib periods are a golden test (at least 85 % of WSJT-X's decodes, `testdata/golden.sh`). OSD and
AP are still open.

### wspr — WSPR
Our decoder: `crates/wspr` decodes Type 1 messages. It uses a sync search over time, frequency and linear drift, Rician soft bits, a textbook Fano decoder, and subtraction with repeat passes. Type 2/3 (compound and hashed calls) are left as a `shortcut`. KNOWLEDGE.md says the sync vector has not been checked against an on-air recording, so it is only tested on synthetic slots at −20 dB.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| WSJT-X `lib/wsprd` | GPL-3.0 (API) | yes | C/Fortran | active | Type 2/3 messages with a callsign hash table (`nhash.c`), OSD after Fano (`osdwspr.f90`), Jelinek stack decoder, noise blanker, deeper search | `samples/WSPR/150426_0918.wav` (2.9 MB); `samples/FST4+FST4W/210115_0058.wav` (1.4 MB); GPL-3.0 | **Run 150426_0918.wav now** (closes the "never on air" gap). Write a spec for Type 2/3 + hash |
| mfsk-core | GPL-3.0-only | yes | Rust | active | WSPR at wsprd sensitivity; **FST4W** (the WSPR successor on LF/MF) | Same samples | Port FST4W decode and Type 2/3 from it |
| rtlsdr-wsprd (Guenael/rtlsdr-wsprd) | GPL-3.0 (API) | yes | C | active | Nothing new: K9AN's wsprd code plus an RTL-SDR front end and WSPRnet upload | — | No action (upload is in TODO as off-by-default) |
| sdroxide `wspr/` | GPL-3.0-or-later | yes | Rust | active | Hash table, corpus test, multi-thread Fano | `tests/wspr_corpus.rs` (corpus not in repo) | Optional read |

Verdict: **unverified on air.** First run the WSJT-X WSPR sample. Then port Type 2/3 hashing and add FST4W (same slot structure).

### js8 — JS8
Our decoder: `crates/js8` handles all five submodes (Normal, Fast, Turbo, Slow, Ultra/JS8 60), one at a time or all at once (MULTI). It uses LDPC BP with four LLR variants and three subtraction passes, and has full directed messaging, inbox and JSC. Per KNOWLEDGE.md it was tested only on black-box vectors from the reference, never on WAV or on-air audio. TODO already lists MULTI, OSD, SIC and JS8 60.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| JS8Call-improved (JS8Call-improved/JS8Call-improved) | GPL-3.0 (API) | yes | C++ | active | MULTI decode, JS8 60, OSD, coherent likelihood, SIC with timing warp, decoder-aided re-demodulation (`JS8_Mode/decoder_aided_redemod.h`, `tools/sic_*`) | `media/tests/*.wav`: 9 files of 360–720 KB, named `{MODE}_{DEPTH}_{EXPECTED_DECODES}`; GPL-3.0 repo, no separate license | **Run these 9 WAVs as a test** (closes TODO §5 "check against real JS8Call"). Write a spec for SIC + coherent likelihood |
| js8call/js8call (original) | GPL-3.0 (API) | yes | C++ | slow | Already the source of our spec | — | None |
| sdroxide `js8` | GPL-3.0-or-later | yes | Rust | active | All four speeds in one channel, built on mfsk-core | — | Optional read for MULTI |

Verdict: **unverified on air.** First use the JS8Call-improved test WAVs with their expected counts, then port MULTI decode and SIC.

**Since then:** OSD runs after belief propagation (`crates/js8/src/ldpc.rs`). The real-WAV test is still open.

### rtty — RTTY (ITA2)
Our decoder: `plugins/channels/fsk/src/rtty.rs` locks onto the strongest tone pair within ±3 kHz. It finds the baud (45.45, 50 or 75), the shift (170, 425, 450 or 850 Hz) and the polarity on its own, and supports a DWD preset. It decodes one signal at a time with no AFC tracking. No on-air check is recorded.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| fldigi (w1hkj, SourceForge 4.2.13) | GPL-3.0-or-later (hdr `src/psk/psk.cxx`; API GPL-3.0) | yes | C++ | active (SF); GitHub mirror slow | Optimal ATC mark/space slicer, AFC, custom baud/shift, KF/raised-cosine filters | — | Reference for the ATC slicer |
| MMTTY (n5ac/mmtty) | LGPL-3.0-or-later (hdr `Main.cpp`; API wrongly says GPL-3.0) | yes | C++ | stale | The standard amateur RTTY demodulator (IIR/FFT/PLL types), AFC, "unshift on space" variants | — | Read its demodulator for a spec |
| csdr-cwskimmer (luarvique) | GPL-3.0 (API) | yes | C++ | active | **RTTY skimmer**: every RTTY signal in the passband at once (used by OpenWebRX+) | — | Port the multi-channel structure (TODO §110 "Skimmers") |
| digirs, sdroxide `rtty.rs` | GPL-3.0 | yes | Rust | active | Same-language RTTY with AFC | — | Optional |

Verdict: **gaps.** The top port is a multi-channel RTTY skimmer from csdr-cwskimmer, with an ATC slicer and AFC from fldigi/MMTTY. No licensed recordings were found; record DWD on 10.1007 MHz.

**Since then:** a skimmer decodes every CW or RTTY signal in the channel at once (`plugins/channels/fsk/src/skimmer.rs`).

### cw — Morse
Our decoder: `crates/sdr-dsp/src/cw.rs` (295 lines) runs inside the radio's CW mode. It uses the envelope, an adaptive threshold, dit-length tracking and the ITU timing rules. The user must tune the tone into the narrow filter, and it decodes one signal. It is tested on synthetic keying with noise.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| csdr-cwskimmer (luarvique) | GPL-3.0 (API) | yes | C++ | active | **CW skimmer**: one decoder per peak across the passband (OpenWebRX+) | — | **Top port**: a skimmer layer over our decoder |
| ggmorse (ggerganov/ggmorse) | MIT (API) | yes | C++ | active | Automatic pitch and speed detection over 200–1200 Hz, so no exact tuning is needed | — | Port the auto-pitch search (permissive, direct port allowed) |
| fldigi CW | GPL-3.0-or-later (hdr) | yes | C++ | active | SOM decoding, matched filter, Farnsworth handling | — | Reference |
| ag1le/morse-wip (Bayesian decoder) | GPL-3.0 (API) | yes | C++ | stale | Probabilistic (Bayesian) decoding of hand-sent Morse | — | Background only |
| multimon-ng `demod_morse.c` | GPL-2.0-or-later (hdr) | yes | C | active | Simple; nothing new | — | None |
| SDRainer (ftl/sdrainer) / mrw (hydrastro/mrw) | MIT (API) | yes | Go / C | active | Small multi-channel skimmers (the SDRainer author says weak signals decode poorly) | — | Optional reads |
| sdroxide-deepcw | AGPL-3.0-only (Cargo.toml); model weights: no license | code yes; model ? | Rust + ONNX | active | Neural CW decoder | — | Skip until the model license is known |
| CW Skimmer (VE3NEA) | closed | **no** | — | — | The reference skimmer | — | EXCLUDED (closed source) |

Verdict: **gaps.** The top port is a multi-channel skimmer (csdr-cwskimmer) plus automatic pitch finding (ggmorse, MIT). No open recordings were found; use the IBP beacons (14.100 MHz etc.) as an on-air test.

**Since then:** the CW skimmer is in (`plugins/channels/fsk/src/skimmer.rs`); automatic pitch finding is still open.

### aprs — APRS / AX.25 1200 baud
Our decoder: `plugins/channels/aprs` handles AFSK 1200 baud (Bell 202) only:
- **Demodulator:** one tone correlator with one slicer, then NRZI and HDLC with a CRC-16 check.
- **APRS parsing:** position, compressed position, Mic-E, messages, objects and status. Weather and telemetry are only labelled, not read out as values.
- **Missing (confirmed by grep):** 300 baud, 9600 baud, FX.25 and IL2P.
- **Testing:** synthetic over-the-air test only.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| Dire Wolf (wb2osz/direwolf) | GPL-2.0-or-later (hdr `src/demod_afsk.c`, `fx25_rec.c`, `il2p_codec.c`; API says GPL-2.0) | yes | C | active | Several demodulators and slicers in parallel (handles de-emphasis "twist"), single and double bit-flip retry against the CRC (FIX_BITS), **FX.25** (Reed-Solomon, readable as plain AX.25 too), **IL2P**, 300 / 2400 / 4800 / **9600 G3RUH**, full APRS decode (weather, telemetry, device id from the destination) | `doc/WA8LMF-TNC-Test-CD-Results.pdf`, `doc/A-Closer-Look-at-the-WA8LMF-TNC-Test-CD.pdf` describe the WA8LMF TNC Test CD (real 144.39 recordings; CD from wa8lmf.net, no license stated, large) | **Top port**: write a spec for the multi-slicer + FIX_BITS demodulator, then 9600 and FX.25. Score against the WA8LMF Track 1/2 counts |
| multimon-ng (EliasOenal/multimon-ng) | GPL-2.0-or-later (hdr `demod_afsk12.c`) | yes | C | active | AFSK2400, FSK9600 (simpler than Dire Wolf) | — | Second reference for 9600 |
| sdroxide `sdroxide-ax25`, `sdroxide-aprs` | GPL-3.0-or-later | yes | Rust | active | AX.25 300/1200/9600, APRS weather/telemetry parsers in Rust | `testdata/packet/ref1200.wav` (112 KB), `ref300.wav` (449 KB), `ref9600.wav` (14 KB); GPL-3.0; probably synthetic | Use the WAVs as quick tests; read the weather/telemetry parser |
| ax25-rs (thombles) | Apache-2.0 (API) | yes | Rust | active | AX.25 frame parsing and KISS (not a demodulator) | — | Optional |
| aprs-rs (packet-net) | MIT (API) | yes | Rust | active | APRS encoder/decoder (no_std) | — | Could replace or extend our parser (permissive) |
| aprs-deviceid `tocalls.yaml` (aprsorg) | CC BY-SA 2.0 (README) | **no** (not on the list) | data | active | Device names from the destination call | — | Download on request only, never bundled |

Verdict: **gaps.** The top port is Dire Wolf's multi-slicer demodulator with bit-fixing (the biggest gain in decoded packets), then 9600 G3RUH (already in TODO), then FX.25/IL2P.

**Since then:** 9600 baud G3RUH runs on the same channel, weather and telemetry are read out as values, gr-APRS's WAVs
are a golden test, and a receive-only APRS-IS iGate passes packets on (`crates/sdr-app/src/ui/igate.rs`). The multi-slicer,
bit-fixing, FX.25, IL2P and 300 baud are still open.

### sstv — SSTV and weather fax
Our decoder: `plugins/channels/sstv` handles:
- **SSTV modes:** Robot 36/72, Martin M1/M2, Scottie S1/S2/DX, PD 50/90/120/180 and Wraase SC2-180.
- **SSTV behaviour:** the mode comes from the VIS code only, so a picture joined halfway is lost. Slant is fixed by fitting a line through the sync pulses.
- **Fax:** 120 lines per minute only (a `shortcut`), IOC 288 and 576, start/stop tones and phasing; no slant correction.
- **Testing:** synthetic tests only.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| Robot36 (xdsopl/robot36) | 0BSD (API) | yes (public-domain-like) | Java | active | **Mode detection from sync pulse width (5 / 9 / 20 ms) without VIS**, so it starts mid-picture; PD 160/240/290 | — | **Top port** (permissive, direct port allowed): no-VIS start and the PD 160/240/290 timings |
| QSSTV (ON4QZ/QSSTV) | GPL-2.0-or-later (hdr `src/main.cpp`; API GPL-3.0) | yes | C++ | active | 34 modes: adds Robot 24, SC2-60/120, Pasokon P3/P5/P7, B/W 8/12, PD160/240/290, MMSSTV MP/MR/ML (16-bit VIS), AVT; FSK ID; **HamDRM digital SSTV** (EasyPal-compatible) | — | Copy the mode table (timings are facts); write a spec for HamDRM on our DRM demodulator |
| slowrx (windytan/slowrx) | ISC (COPYING) | yes | C | slow | Sync-based slant correction, FSK ID | — | Optional |
| MMSSTV (n5ac/mmsstv) | LGPL-3.0-or-later (hdr `Main.cpp`; API says GPL-3.0) | yes | C++ | stale | Original MP/MR/ML/MN/MC modes, narrow modes | — | Reference for the MMSSTV-only modes (the brief said closed, but it was opened under LGPL) |
| colaclanth/sstv | GPL-3.0 (API) | yes | Python | stale | — | `examples/m1.ogg` (0.9 MB, Martin 1); GPL-3.0 | Use as a test file |
| fldigi WEFAX | GPL-3.0-or-later (hdr) | yes | C++ | active | 60/90/120/240 LPM, slant adjustment, automatic start | — | Write a spec for the extra LPM + slant |
| isobar (skgsara/isobar) | GPL-3.0 (search metadata) | yes | C++ | active | WEFAX decoder, new project | — | Optional |
| sdroxide `sstv.rs`, `sstv_slant.rs`, `wefax.rs` | GPL-3.0-or-later | yes | Rust | active | Second slant pass along the sync column, WEFAX in Rust | — | Optional read |

Verdict: **gaps.** The top port is Robot36's VIS-less mode detection (0BSD). Then add QSSTV's extra mode timings and fax slant correction plus other LPM. Test with the m1.ogg file.

---

### Missing decoders in this area
"RTL-SDR can receive?": HF means direct sampling (up to about 14 MHz) or an upconverter. Every HF mode here is SSB audio, so the existing USB demodulator feeds it.

| Signal | Band | Best open-source source (license) | Effort S/M/L | Value H/M/L | RTL-SDR can receive? | Notes / EXCLUDED reason |
|---|---|---|---|---|---|---|
| PSK31/63/125, QPSK, PSKR | HF (14.070, 7.040) | fldigi (GPL-3.0+); digirs (Rust, GPL-3.0); csdr bpsk31 (GPL-3.0) | S–M | H | HF: DS/upconv | **Done** (`plugins/channels/psk`). Still the most common keyboard mode after FT8 |
| FST4W | LF/MF/HF (136 kHz, 474 kHz) | mfsk-core (Rust, GPL-3.0-only); WSJT-X (GPL-3.0) | S (reuses WSPR) | M | DS | WSPR successor on 2200 m / 630 m |
| Q65 | 6 m, EME, VHF scatter | mfsk-core; WSJT-X | M | M | 50 MHz yes | WSJT-X sample folders per sub-mode |
| MSK144 (meteor scatter) | 50.280, 144.360 | mfsk-core; WSJT-X | M | M | yes | `samples/MSK144/*.wav` |
| JT65 / JT9 / FST4 | HF, EME | mfsk-core; WSJT-X | S (with mfsk-core) | L | DS | Old modes; one WSJT-family crate covers them all |
| JTTY | HF | mfsk-core; WSJT-X 3.2 | S | L | DS | New WSJT-X mode |
| PI4 beacons | 50/70/144/432 MHz | sdroxide (GPL-3.0+); public PI4 spec (pi4.info) | M | M | yes | Danish OZ7IGY beacons send PI4: local value |
| CW skimmer | all HF | csdr-cwskimmer (GPL-3.0); ggmorse (MIT) | M | H | yes | **Done** (`fsk/src/skimmer.rs`). See the cw section |
| RTTY skimmer | HF | csdr-cwskimmer (GPL-3.0) | M | M | yes | **Done** (`fsk/src/skimmer.rs`). See the rtty section |
| AX.25 9600 G3RUH | 70 cm, satellites | Dire Wolf (GPL-2.0+); multimon-ng (GPL-2.0+) | M | M | yes | **Done** (`sdr_dsp::packet::G3ruhDemod`, in `aprs` and `cubesat`) |
| FX.25 / IL2P | 2 m packet | Dire Wolf (GPL-2.0+) | M | L–M | yes | FX.25 frames already read as AX.25; RS gives better reception |
| HF packet 300 baud | 10.1476 (HF APRS), 14.105 | Dire Wolf; digirs; sdroxide | S | M | DS | Same HDLC layer, different modem. Robust Packet (RPR) is EXCLUDED: proprietary SCS |
| Olivia / Contestia | HF | fldigi (GPL-3.0+); digirs; sdroxide | M | M | DS | Olivia is also used by "Shortwave Radiogram" broadcasts |
| MFSK16/32/64 (+ images) | HF, broadcast | fldigi; digirs; sdroxide | M | M | DS | Shortwave Radiogram sends MFSK32/64 text and images on broadcast frequencies (heard in Europe) |
| THOR / DominoEX / IFKP / FSQ / Throb | HF | fldigi; digirs | M | L | DS | Niche keyboard modes |
| Feld Hell (and FSK Hell variants) | HF | fldigi; sdroxide | S | L | DS | Shown as a scrolling raster, not text |
| MT63 | HF (US emergency comms) | fldigi; hf (DavidGriffith/hf, GPL-2.0+, stale); sdroxide | M | L | DS | |
| FreeDV RADE V1 | 14.236, 7.177 | radae / rade_c (BSD-2); freedv-gui (LGPL-2.1) | L | M | DS | Neural (FARGAN, inside Opus, BSD) needs a big model/runtime; `wav/all_radev1.wav` (0.8 MB) |
| Mondrian 1 (neural HF voice) | wherever FreeDV is heard, USB | ibelinp/mondrian-vocoder (MIT, C99) | M | M | DS | Learned values on 47 OFDM carriers, 2.4 kHz wide; weights 15 MB (Lite 3.2 MB) downloaded on request; test vectors in `c/testdata` |
| FreeDV 700D / 700E / 1600 | HF | codec2 (LGPL-2.1, can be relicensed to GPL-3 under §3) | M–L | L–M | DS | Needs codec2 700C and 1300 (we have only 3200/1600) plus the OFDM/FDMDV modems; `freedv-gui/wav/ve9qrp_{700d,700e,1600}.wav` (~1.8 MB each) |
| Digital SSTV (HamDRM / EasyPal) | 14.233 etc. | QSSTV (GPL-2.0+) | M | M | DS | Reuses RustSDR's DRM demodulator (`plugins/channels/drm`) |
| SSTV extra modes (P3/5/7, PD160/240/290, MMSSTV MP/MR/ML, Robot 24) | HF / VHF | QSSTV; Robot36 (0BSD); MMSSTV (LGPL-3.0+) | S | M | yes | Timing tables only |
| WEFAX 60/90/240 LPM | HF | fldigi (GPL-3.0+) | S | L | DS | Remove the `shortcut` in fax.rs |
| ALE 2G (MIL-STD-188-141) | HF 2–30 MHz | openALE (MIT, active, early); gr-ale (GPL-3.0+ hdr, stale); LinuxALE (no license, stale → not usable) | M | M | DS | 8-FSK + Golay(24,12); popular with SWLs; shows call signs of military and NGO nets |
| ARDOP (monitor) | HF Winlink | ardopcf (pflarue/ardop, MIT) | L | L | DS | Open protocol; content is B2F mail. Watching ARQ traffic is receive-only and allowed |
| PACTOR-I | HF | hf (GPL-2.0+, stale) | M | L | DS | Only PACTOR-I is open. **PACTOR II/III/IV: EXCLUDED** (proprietary SCS) |
| SITOR-A / AMTOR ARQ | HF maritime | hf `hfkernel/fsk/amtor.c` (GPL-2.0+, stale) | M | L | DS | Almost gone from the air; FEC mode (SITOR-B) is already in NAVTEX |
| G-TOR | HF | hf (GPL-2.0+) | M | L | DS | Practically extinct |
| VARA HF/FM | HF / VHF | none | — | — | — | **EXCLUDED:** closed protocol |
| CLOVER | HF | none | — | — | — | **EXCLUDED:** proprietary |
| CODAR | HF | — | — | — | — | Skipped: radar, no content (per brief) |
| HFDL | HF | — | — | — | — | Group A |

## Group E: satellites, imaging and TV

How licences were checked: `gh api repos/<o>/<r> --jq .license.spdx_id`. Where that returned nothing or NOASSERTION, I read
the LICENSE/readme file and a source header (named in the cell). GitLab and Codeberg projects were checked through their
APIs and raw source headers. Maintenance is measured from the last push: active means under 1 year, slow 1–3 years, stale over 3 years.

A new project that covers this whole group: **OnAir-SDR** (adswill/OnAir-SDR), GPL-3.0-or-later (API says GPL-3.0; the
`SPDX-License-Identifier: GPL-3.0-or-later` header in `core/include/dect2/t2/*.h` confirms the "or later"). It is active, mostly C++
and claims 412 modes. It has modules for DVB-T2 (`t2/`), DVB-S2, QO-100, ISDB-T, ATSC, ATV (comb, ghost cancel, VBI, BTSC), FPV, Meteor,
HRPT, FY-3, Elektro, GK-2A, GOES, cubesat (gr-satellites style), SSDV/Wenet, GNSS (BeiDou, GLONASS, velocity, RINEX, RTCM3) and SBAS.
Its own `docs/REAL-SIGNALS.md` puts every one of these under "Modes with no real recording yet". So its code may be ported, but it
has the same gap as RustSDR: none of it has been checked on air. Use it as a second reference, never as the only one.

---

### wxsat — Weather satellite pictures (NOAA APT, Meteor-M LRPT)
Our decoder: NOAA APT (FM, 2400 Hz subcarrier, sync A/B, grey 2080-word lines) and Meteor-M LRPT at 72 ksym/s in QPSK or OQPSK. The chain is
encoded-ASM acquisition over 8 mappings, soft Viterbi, CCSDS derandomiser, RS(255,223)×4 dual basis, VCDU/M_PDU, and MSU-MR JPEG-like strips
per APID 64–69. It has been tested only on its own synthesiser. **It has no NRZ-M differential decoding and no 80k interleaved mode**:
I grepped `plugins/channels/wxsat/src` for diff, nrzm and interleav and found nothing. Meteor-M N2-3 and N2-4, the only live LRPT
satellites and the two presets RustSDR offers, send 72k OQPSK with NRZ-M differential coding. SatDump's "METEOR M2-x LRPT 72k" pipeline sets
`diff_decode: true` and `m2x_mode: true`, and meteor_decode needs `--diff`. So RustSDR's encoded-ASM template (no NRZ-M) will most likely **never
lock on a real N2-3/N2-4 pass**.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| SatDump/SatDump | GPL-3.0 (API) | yes | C++ | active | Meteor M2-x mode: NRZ-M diff decode after Viterbi (`common/codings/differential/nrzm.h`), the 80k interleaved mode (`DeinterleaverReader`), and frame sync on decoded bits with Viterbi phase {0°,90°}. Also MSU-MR calibration, RGB composites, map projection/overlay, NOAA APT with noise reduction and auto-crop, and HRPT for NOAA, Meteor, MetOp and FY-3 (about 90 pipeline files in `resources/pipelines/`) | none in repo | Port the NRZ-M + M2-x path from `plugins/meteor_support/meteor/module_meteor_lrpt_decoder.cpp`; later composites/projection |
| dbdexter-dev/meteor_decode | MIT (API) | yes | C | stale | `--diff` (differential), `--int` (80k deinterleave), automatic RGB123/RGB125 composite from active APIDs, APID 70 dump | none | Easiest code to port for diff + deinterleave (MIT, small C) |
| dbdexter-dev/meteor_demod | MIT (API) | yes | C | stale | OQPSK/QPSK demod at 72k/80k, soft-symbol `.s` output | none | Optional `.s` soft-symbol export (interop with SatDump/meteor_decode) |
| Digitelektro/MeteorDemod | MIT (API) | yes | C++ | slow | Demod + decode in one, map projections (equidistant/Mercator), coastline/city overlays from TLE, IR false colour and rain composites | none | Reference for map overlay using the orbit RustSDR already fetches |
| artlav/meteor_decoder | GPL-3.0 (API) | yes | Pascal | stale | Original LRPT decoder (72k QPSK only) | none | Nothing new |
| martinber/noaa-apt | GPL-3.0 (API) | yes | Rust | slow | APT: contrast from the telemetry wedges, false colour, rotation for south-to-north passes, map overlay from TLE, timestamps | none in repo | Telemetry-wedge contrast and false colour, as Rust code (low priority: APT satellites are off) |
| Xerbo/aptdec | GPL-2.0-or-later (API says GPL-2.0; `src/main.c` header has "either version 2 … or any later version") | yes | C | stale | APT temperature calibration from wedges, MCIR, palettes | none | Same as noaa-apt; pick one |
| f4exb/sdrangel (demodapt) | GPL-3.0-or-later (`atvdemod.cpp` header) | yes | C++ | active | APT projected onto the map (plate carrée), transparency thresholds, auto-start on AOS | none | Map overlay idea (already in TODO) |
| LRPTofflineDecoder | closed freeware | **no** | — | — | — | — | Do not use |
| OnAir-SDR (meteor/, wxsat/) | GPL-3.0-or-later (SPDX header) | yes | C++ | active | Meteor rx + composites + pass report | none (its own list says no real Meteor recording) | Second reference only |

Recordings: the Signal ID Wiki LRPT page links one I/Q raw file (mega.nz, size, satellite and rate not stated, no licence stated).
It is probably old N2 72k QPSK, which would test the non-diff path. SatNOGS network observations of Meteor M2-3 (137.9 MHz) carry audio
and waterfalls; I did not check their licence.

Verdict: **gaps, unverified on air.** First port NRZ-M differential decoding (and its encoded ASM) for N2-3/N2-4 from meteor_decode (MIT)
or SatDump. Without it the two Meteor presets most likely decode nothing. The 80k interleaved mode costs little to add in the same change. After that: RGB composites
and a map overlay. Also fix the one-VCDU-counter-for-all-VCs item already in TODO.

**Since then:** NRZ-M decoding and the 80k interleaved mode (`lrpt80`, checked on synthetic soft bits only) are in, the
VCDU counter is kept per virtual channel, and a real Meteor-M N2-4 recording (all 20 frames SatDump finds) and a NOAA APT
pass are golden tests. NOAA HRPT, MetOp AHRPT and GOES HRIT are decoded too, so far on synthetic signals only.

---

### gnss — Satellite navigation (GPS L1 C/A, Galileo E1-B, GLONASS L1OF)
Our decoder: FFT acquisition, DLL + FLL-assisted Costas tracking, GPS LNAV, Galileo I/NAV (Viterbi, CRC-24, ephemeris), GLONASS L1OF
(FDMA, Hamming, RK4), and a least-squares fix with DOP, sky plot and map. Galileo is tracked as BOC(1,1) on E1-B only, with a fixed 18 s leap
second and no velocity, BeiDou, SBAS, OSNMA, RINEX or NMEA output (checked in `docs/specs/gnss.md` and by grep). It is **tested only on synthetic
signals and the demo radio.** `tests/capture.rs` can run a `.cu8` capture but has not been fed a real one.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| gnss-sdr/gnss-sdr | GPL-3.0 (API) | yes | C++ | active | GPS L1/L2C/L5, Galileo E1 (CBOC)/E5a/E5b/E6, GLONASS L1/L2, BeiDou B1I/B3I, SBAS L1, OSNMA, velocity, RINEX/NMEA/RTCM output, real-capture tests | `2013_04_04_GNSS_SIGNAL_at_CTTC_SPAIN.tar.gz` (sourceforge.net/projects/gnss-sdr/files/data/), 4 MS/s, 16-bit interleaved IQ, 1.6 GB unpacked, licence not stated | **Run our receiver on the CTTC file first** (GPS L1 at 4 MS/s). Then port velocity and SBAS |
| tomojitakasu/PocketSDR | BSD-2-Clause (LICENSE.txt read; API NOASSERTION) | yes | C/C++/Python | active | Nearly every open signal: GPS L1C/L2C/L5, Galileo E1/E5/E6, BeiDou B1I/B1C/B2a/B3I, GLONASS L1OF and CDMA, QZSS, NavIC, SBAS. Documented algorithms (`doc/algo_desc.md`, low-C/N0 tracking, LDPC/FEC notes) | `sample/`: `L1_20211125_004000_12MHz_I.bin` 1.2 MB and `L1_20211201_054600_24MHz_I.bin` 2.4 MB (BSD-2 repo), plus `.link` files pointing to longer multi-band captures | Best permissive source: use for BeiDou B1C/B1I and SBAS. Its small samples suit an acquisition test |
| tomojitakasu/RTKLIB | BSD-2-Clause + two clauses about bundled Windows binaries (readme.txt read; API empty) | yes | C | slow | SBAS message decoding and corrections (`sbas.c`), RINEX/NMEA/RTCM I/O, ionosphere/troposphere models, RAIM | `test/data` (RINEX) | Port the Klobuchar ionosphere + Saastamoinen troposphere models if missing, and `sbas.c` |
| rtklibexplorer/RTKLIB (demo5) | BSD-2-Clause (license.txt read; API NOASSERTION) | yes | C | active | Same as RTKLIB, better maintained | — | Use this fork rather than upstream |
| taroz/GNSS-SDRLIB | GPL-2.0-or-later (README "either version 2 … or any later version"; API empty) | yes | C | stale | GPS/Galileo/QZSS/BeiDou/GLONASS software receiver with RTL-SDR front end, RINEX out | `test/data` IF data (small) | Nothing PocketSDR does not do better |
| daniestevez/galileo-osnma | Apache-2.0 (API) | yes | Rust | active | Galileo OSNMA: checks the navigation data is genuine (TESLA chain, Merkle tree). Works with the I/NAV pages we already decode | test vectors in repo | **Add as a crate dependency.** The user downloads the public key and Merkle root from the GSC (download only). Spoofing protection matters in the Baltic |
| rtk-rs/rinex | MPL-2.0 (API) | yes | Rust | active | RINEX read/write | — | Add RINEX observation/nav export only if asked |
| rtk-rs/gnss-rtk | AGPL-3.0 (API) | yes | Rust | active | PPP/RTK solvers | — | Later, only if precise positioning is wanted |
| berthubert/galmon | GPL-3.0 (API) | yes | C++ | active | Galileo/GPS monitoring, ephemeris discontinuities, spoofing/jamming signs | — | Idea source for a jamming/spoofing indicator |
| swift-nav/libswiftnav | LGPL-3.0 (API) | yes | C | active | Ephemeris, ionosphere, coordinate helpers | — | Fallback reference |
| osqzss/gps-sdr-sim | MIT (API) | — | C | active | GPS signal **generator** (transmit) | — | EXCLUDED (transmit tool). Generating a file offline for a test only would be allowed but is not needed |
| OnAir-SDR (gnss/, sbas/) | GPL-3.0-or-later | yes | C++ | active | BeiDou, velocity, RINEX, RTCM3, SBAS engine, jamming map | none real | Second reference |

Verdict: **unverified on air.** First run the GNSS-SDR CTTC 4 MS/s capture (and PocketSDR's small L1 samples) through `tests/capture.rs`.
That checks LNAV, the first fix and the week rollover without an antenna. Then add OSNMA (galileo-osnma, Apache-2.0, Rust), then SBAS/EGNOS
from RTKLIB/PocketSDR (BSD-2). Both use the L1 capture RustSDR already makes.

---

### atv — Analog TV and FPV video
Our decoder: FM (FPV, 23 cm ATV) and AM-VSB negative video, 625/50 and 525/60 auto-detected, PAL/NTSC colour, H flywheel with matched-filter
sync, dropout concealment, frame averaging, an FM sound subcarrier, an FPV channel scan, and PNG/sequence recording. Tested on its own synthesiser
(`synth.rs`) only. TODO lists "FPV video on a real transmitter". There is no SECAM, NBTV, teletext/VBI or NICAM (checked by grep).

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| isaacbentley/fpv-drone-analog-rs | GPL-3.0-or-later (API + README badge) | yes | Rust | active | PLL FM demodulator, measured 6–17 dB better demodulated SNR at ≥25 MS/s; wideband detection without a channel table; cepstral check against CW carriers; vertical-sync confirmation; cross-batch spectral integration; carrier localisation | SigMF input supported; no captures found in the README | **Port the PLL FM demod and the detection stages.** Rust GPL-3.0+, so the port is direct |
| isaacbentley/fpv-viewer-rs | GPL-3.0-or-later (API) | yes | Rust | active | Sweep planning against the channel table (6 tunes for 40 channels at 61.44 MS/s), band panel, carrying the PAL/NTSC verdict from the sweep | — | Already in KNOWLEDGE.md; take the sweep plan for the scan |
| f4exb/sdrangel (demodatv) | GPL-3.0-or-later (source header) | yes | C++ | active | Synchronous VSB AM detector, SSB-with-carrier modes, NBTV and custom line counts, more FM demod variants | — | Port the synchronous AM-VSB detector for 70 cm ATV |
| OnAir-SDR (atv/, fpv/) | GPL-3.0-or-later | yes | C++ | active | PAL comb filter and 3D comb, ghost cancelling, motion-compensated enhancement, VBI, BTSC/second sound | none real | Look at its PAL comb filter (better colour than a notch) |
| TVSharp / TVSharper | no licence (TVSharp-archive is a decompile) | **no** | C# | — | RTL-SDR analog TV | — | Do not use |
| martinmarinov/TempestSDR | GPL-3.0 (API) | yes | C/Java | stale | Video sync recovery from unknown line/frame rates | — | Only for the TEMPEST tool, which has its own guardrails; not for ATV |
| fsphil/hacktv (moved to Codeberg) | — | — | C | — | Transmitter (PAL/NTSC/SECAM/MAC) | — | **EXCLUDED: transmit only.** It has no receive side. RustSDR's `synth.rs` already covers test patterns |
| mattgodbolt/PALindrome | MIT (API) | yes | — | — | Real PAL SigMF captures (32 MS/s RX888, 20 MS/s Airspy, git-LFS) | MIT | Use to check our PAL decoder |

Verdict: **unverified on air.** Port the PLL FM discriminator and the detection steps from fpv-drone-analog-rs (Rust, GPL-3.0+).
Then make one real FPV capture with the HackRF. SECAM/teletext have little value: there is no analog broadcast TV in Europe.

---

### dvbt — Digital TV (DVB-T, DVB-T2 detection)
Our decoder: the finder (any radio) reads DVB-T/T2 from the cyclic prefix and P1, plus TPS and MER. The receiver (≥9.14 MS/s) decodes DVB-T to
TS, lists services from PAT/PMT/SDT and records a `.ts`. Hierarchical streams, DVB-T2 beyond P1, pictures and sound are not decoded
(`docs/specs/dvbt.md`). It has **not been checked on a real off-air recording**. Denmark is DVB-T2 only, so there is no local DVB-T to test against.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| f4exb/sdrangel (demoddvb) | GPL-3.0-or-later (SDRangel source headers) | yes | C++ | active | **DVB-T including hierarchical (HP/LP) streams, full DVB-T2 (T2-base and T2-Lite, 1K–32K, PP1–PP8, rotated constellations, 16K/64K LDPC, multi-frame time interleaving, FEF skip), DVB-S/S2/S2X**, EPG, Freesat, HbbTV, plays services | — | **Main source for DVB-T2 and hierarchical DVB-T** |
| drmpeg/gr-dvbs2rx | GPL-3.0 (API) | yes | C++ | active | DVB-T2 and DVB-S2 receiver blocks (L1 signalling, LDPC/BCH, de-interleavers) | w6rz.net test streams (TS) | Second reference for T2 |
| drmpeg/gr-dvbt2 | GPL-3.0 (API) | yes | C++ | stale | DVB-T2 **transmitter** | w6rz.net T2 TS test streams: VV003-CR23, VV009-4KFFT, VV018-MISO (`adv32k256qam.ts`…); licence not stated | Only as a source of test vectors: build T2 IQ offline for tests (no transmission) |
| gnuradio/gnuradio (gr-dtv) | GPL-3.0 (API) | yes | C++ | active | DVB-T receiver (reference), ATSC receiver, DVB-T2/S2 transmitters | Ron Economos' DVB-T IQ files `adv16.cfile`, `adv64.cfile` (named on discuss-gnuradio; licence not stated) | **Get adv16/adv64.cfile for our first real-ish DVB-T check** |
| OnAir-SDR (dvbt/, t2/) | GPL-3.0-or-later (SPDX header) | yes | C++ | active | T2 receiver split into small files (t2fec, t2l1, t2plp, t2interleave, T2-MI) | its owner's own DVB-T file: licence unknown, not shipped | Readable third reference for T2 |
| xdsopl/LDPC | 0BSD (API) | yes | C++ | stale | Fast soft LDPC decoders and DVB-S2/T2 tables | — | Candidate LDPC core for both T2 and S2 |

Verdict: **gaps, unverified on air.** First DVB-T2 (the only terrestrial TV in Denmark), ported from SDRangel's demoddvb (GPL-3.0+).
Build the LDPC/BCH once so DVB-S2 can reuse it. Before that, check our DVB-T chain on gr-dtv's adv16/adv64 `.cfile` captures.

---

### Missing decoders in this area
| Signal | Band | Best open-source source (license) | Effort S/M/L | Value H/M/L | RTL-SDR can receive? | Notes / EXCLUDED reason |
|---|---|---|---|---|---|---|
| Meteor-M N2-3/N2-4 LRPT with NRZ-M (fix to wxsat, not new) | 137.1/137.9 MHz | meteor_decode (MIT), SatDump (GPL-3.0) | S | H | yes | **Done** (`wxsat/src/lrpt.rs`), with the 80k interleaved mode |
| DVB-T2 receiver | UHF 470–694 MHz | SDRangel demoddvb (GPL-3.0+), gr-dvbs2rx (GPL-3.0), OnAir t2 (GPL-3.0+) | L | H | no (8 MHz; finder only); HackRF yes | Denmark's only terrestrial TV. LDPC/BCH shared with DVB-S2. Output stays `.ts` (no video codec) |
| Cubesat telemetry: AX.25 1k2 AFSK / 9k6 G3RUH FSK, then GMSK/BPSK families (AX100, CCSDS, USP, AO-40 FEC…) | 145.8–146, 435–438 MHz | gr-satellites (GPL-3.0; 423 SatYAML satellite files, ~45 deframer families), satnogs-decoders (AGPL-3.0, GitLab; 173 Kaitai Struct telemetry layouts), gr-satnogs (GPL-3.0+) | M (G3RUH + AX.25 S, families M–L) | H | yes | **Done** (`plugins/channels/cubesat`: AFSK, G3RUH, BPSK, AX100, CCSDS, AO-40 FEC, SatNOGS layouts the user loads). RustSDR's APRS already has HDLC/AX.25. Test WAVs: daniestevez/satellite-recordings (Unlicense, 94 files, about 82 MB, 48 kHz). The SatNOGS DB transmitter list must be downloaded on request only, never bundled |
| DVB-S/S2 DATV on QO-100 (beacon 10491.5 MHz, 1.5 MS/s DVB-S2) | 10.49 GHz via LNB (IF ~739–749 MHz) | SDRangel demoddvb/demoddatv (GPL-3.0+), leansdr/leandvb (GPL-3.0, stale), gr-dvbs2rx (GPL-3.0), xdsopl/LDPC (0BSD) | L (DVB-S alone M) | H for dish owners | yes for ≤1.5 MS/s with LNB + bias-T (TODO notes 13–18 V); wider needs HackRF | Done: plugins/channels/datv (DVB-S, DVB-S2 QPSK/8PSK, normal and short frames, service names, .ts recording). Shares LDPC/BCH with DVB-T2. DATV-Express and longmynd/Minitiouner are TX or dedicated hardware: not applicable |
| Galileo OSNMA (navigation message authentication) | L1 1575.42 MHz | daniestevez/galileo-osnma (Apache-2.0, Rust) | S | H | yes | Uses the I/NAV we already decode. Public key and Merkle root are downloaded by the user (registration at the GSC). This is verification, not decryption |
| SBAS / EGNOS on L1 | 1575.42 MHz | RTKLIB `sbas.c` (BSD-2), PocketSDR (BSD-2), GNSS-SDR (GPL-3.0) | S–M | M | yes (same capture as GPS) | 250 bps, K=7 Viterbi (already in repo). Integrity and corrections, about metre-level gain |
| BeiDou B1C (1575.42) / B1I (1561.098) | L1 | PocketSDR (BSD-2), GNSS-SDR (GPL-3.0) | M | M | yes | B1C is in the same capture as GPS/Galileo, so it adds satellites without retuning. B1I needs its own capture. TODO already lists B1I |
| GPS L5 / Galileo E5a, GPS L2C | 1176.45 / 1227.6 MHz | PocketSDR (BSD-2), GNSS-SDR (GPL-3.0) | M–L | M | tunes yes; a full 10.23 Mchip/s lobe needs ~20 MS/s (HackRF). Needs an L5-capable antenna | Dual-frequency ionosphere removal |
| GNSS jamming/spoofing indicator | L1 | galmon (GPL-3.0), OnAir gnss_interf (GPL-3.0+) | S–M | M | yes | AGC/noise-floor and C/N0 jumps. Relevant around the Baltic. Not a new decoder |
| Meteor-M HRPT | 1700 MHz, 665.4 kbit/s | SatDump (GPL-3.0), LeanHRPT-Decode/Demod (GPL-3.0+, header read; stale) | M | M | yes at 2.4 MS/s, but needs a tracked dish + LNA | Reuses the RS and CCSDS parts of wxsat. MSU-MR at full 1 km resolution |
| MetOp-B/C AHRPT | 1701.3 MHz, 2.33 Mbit/s QPSK | SatDump (GPL-3.0) | M | M | marginal; HackRF/Airspy better | **Done** (`ahrpt`, synthetic signals only). Tracked dish. Reuses wxsat Viterbi + RS (CCSDS) |
| FengYun-3 AHRPT/MPT | 1704.5 MHz | SatDump (GPL-3.0) | M–L | L | marginal | Tracked dish |
| NOAA HRPT | 1698/1707 MHz | SatDump, LeanHRPT (GPL-3.0) | M | L | yes | **Done** (`hrpt`). NOAA-15/18/19 are switched off (as the wxsat doc says), so this is for old recordings only |
| GOES-R HRIT/EMWIN | 1694.1 MHz | goestools (BSD-2, slow), SatDump | M | L | yes with dish | **Done** (`hrit`, synthetic signals only). Below the horizon from Denmark (GOES-East at 75°W) |
| GK-2A LRIT | 1692.14 MHz | xrit-rx (MIT, slow), SatDump | M | L | yes with dish | Below the horizon from Europe (128.2°E) |
| Elektro-L LRIT/HRIT | 1691 MHz | SatDump (GPL-3.0) | M | L | yes with dish | About 5° elevation from Denmark (76°E slot): marginal |
| EUMETCast (Meteosat/MTG data) | Ku-band DVB-S2 | — | — | — | — | EXCLUDED: needs EUMETSAT's key unit and a closed client (decrypting without the user's own key) |
| SSDV / Wenet balloon and cubesat pictures | 434–443 MHz | ssdv (GPL-3.0-or-later, Codeberg, header read), projecthorus/wenet (GPL-3.0), horusdemodlib (LGPL-2.1) | S–M | M | yes | Overlaps the sonde group (Horus). SSDV is also sent by some cubesats |
| ISDB-T (incl. one-seg) | UHF | gr-isdbt (GPL-3.0-or-later, header read; slow), e04/web-isdb-t-viewer (Apache-2.0, RTL-SDR one-seg) | M | L | one-seg yes (430 kHz) | Not used in Europe (Japan and South America) |
| ATSC 1.0 / DTMB | UHF | gr-dtv (GPL-3.0); OnAir dtmb (GPL-3.0+) | L | L | no | Not used in Europe |
| SECAM, teletext/VBI, NICAM, NBTV in ATV | — | SDRangel (GPL-3.0+), OnAir atv | S–M each | L | — | No analog broadcast in Europe; only amateur ATV/FPV are left |
| Digital FPV (DJI O3/O4, Walksnail, HDZero), wfb-ng/OpenIPC | 5.8 GHz | — | — | — | — | EXCLUDED: proprietary and/or encrypted links. wfb-ng is decryptable only with the user's own key pair (KNOWLEDGE.md already says so) |
| Weather radar | C-band 5.6 GHz | — | — | L | no | EXCLUDED as a decoder: no data payload, only pulses (the existing radar/activity tools cover detection) |
| Inmarsat, Iridium | L-band | — | — | — | — | Group A |
| ISS APRS / SSTV | 145.825 / 145.800 MHz | — | — | — | — | Group D (RustSDR APRS and SSTV already cover them) |
| hacktv-style analog TV transmit | — | — | — | — | — | EXCLUDED: transmit only |

## Group F: broadcast and cellular

How the license column was checked: "gh" means `gh api repos/<o>/<r>/license` returned a clear SPDX id. "header" means a source-file header was read, and "or later" was confirmed there. "GitLab API" means the GitLab project API. Maintenance status uses `pushed_at` as of this survey.

Repo paths checked before claiming something is missing: `plugins/channels/{dab,drm,cellscan,gsm}`, `crates/sdr-dsp/src/rds.rs`, `plugins/channels/radio/src/lib.rs` (WFM, stereo, SCA), `docs/specs/{dab,drm,gsm}.md` and `TODO.md`.

### dab — DAB / DAB+ digital radio
Our decoder: The decoder covers the Mode I OFDM frame, the FIC (FIG 0/0, 0/1, 0/2, 1/0 and 1/1), MPEG Layer II, DAB+ through faad2, the dynamic label and the MOT slideshow in X-PAD (header mode). It also scans blocks 5A–13F. Not implemented: TII, FIG 0/8 and 0/13, packet mode, DL Plus, MOT directory mode (so no SPI/EPG), announcements and service following. It has been tested only on its own synthetic signal. No off-air capture has been decoded (spec and TODO). The MOT field layouts are marked [unverified].

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| SDRangel `modemdab` + `modemdr` (f4exb/sdrangel) | GPL-3.0-or-later (gh GPL-3.0 + header "version 3 … or any later") | YES | C++ (no Qt in the modem libs) | active | TII detection; three-symbol differential and decoder-aided coherent detection (about 0.7–0.9 dB better than plain differential); null-symbol CNR, MER and Viterbi re-encode BER; FIG 0/18 and 0/19 announcements; FIG 0/6, 0/21 and 0/24 service following; packet mode; DL Plus; MOT directory mode; SPI/EPG; Journaline; full EBU Latin charset | None in the repo (the README mentions an "11B recording" that is not published) | **Port**: TII (`dabtii.cpp`, about 5 kB) and three-symbol detection (`dabofdm.cpp`). Also port the shared data layer from `modemdr`: MOT directory mode, SPI (TS 102 818/102 371), Journaline (TS 102 979) and the charset. `modemdr` is shared with DRM, so one port serves both decoders |
| Qt-DAB (JvanKatwijk/qt-dab) | GPL-2.0-or-later (gh GPL-2.0; header "version 2 … or any later") | YES | C++ | active | TII with transmitter map, EPG, Journaline, ETI output, scan/DX tools | Reads its own `.sdr` (s16le) and `.raw` (u8) dumps. No public sample set with a license found | Reference only. Its TII transmitter database is third-party data: download on request, never bundle |
| dab-cmdline (JvanKatwijk) | GPL-2.0-or-later (header) | YES | C++ | active | Qt-DAB's decoder as a library | — | None beyond Qt-DAB |
| welle.io (AlbrechtL) | GPL-2.0-or-later (gh NOASSERTION; COPYING + header "version 2 … or any later") | YES | C++ | active | welle-cli web server, TII, documented raw-file formats (u8 / s8 / s16le) | Format docs at albrechtl.github.io/devices/rawfile; no samples | Accept welle.io raw files as recording input, so users can share captures |
| dablin (Opendigitalradio) | GPL-3.0-or-later (header) | YES | C++ | active | ETI/EDI input, DL Plus, slideshow | — | Low priority: ETI input |
| eti-stuff (JvanKatwijk) | GPL-2.0-or-later (header) | YES | C++ | active | IQ to ETI | — | Test aid: make ETI from a capture and compare our FIC and sub-channels with dablin's output |
| AbracaDABra (KejPi) | MIT (gh) for the app; its demodulator `dabsdr` is a **binary-only library** (`lib/` holds only .dylib/.so files and headers) | App YES, demodulator NO | C++ | active | SPI/EPG browser, RadioDNS, TII map, DL Plus, announcements, reconfiguration | — | The MIT app-layer code for SPI/EPG and DL Plus may be read and ported. The demodulator is not available as source |
| DAB-Radio (williamyang98) | MIT (gh) | YES | C++ | slow | A complete MIT OFDM receiver plus MOT. Its `docs/` folder has the ETSI EN 301 234 (MOT) and TS 101 499 (SlideShow) PDFs that our spec could not fetch | The `raw-iq-data` release has real baseband IQ (Sydney 9A/9B/9C, UK, Heisensoppings 11D; 84–256 MB zips) besides pre-demodulated bit files; no separate licence on the files (local tests only) | Read the two PDFs to resolve the [unverified] MOT fields |
| fmlist_scan (hayguen) | GPL-3.0 (gh) | YES | Shell / C | active | Headless FM and DAB band logging with TII and RDS (uses the AbracaDABra library) | — | An idea for the scan view only |

Verdict: **unverified on air**. First, decode one real Band III capture (a 2.048 MS/s rtl_sdr recording, in welle.io raw format). Then port TII and three-symbol detection from SDRangel `modemdab`, and DL Plus, packet mode and SPI from `modemdr`.

**Since then:** TII with per-transmitter delays, SPI/EPG (ported from SDRangel `modemdr`), DL Plus, the slideshow from a
packet-mode sub-channel at its TriggerTime, announcements, service following and per-carrier soft-bit weighting are in
(`plugins/channels/dab`). A real ensemble, its DAB+ audio, the label and the slideshow decode on air. Journaline is still
open.

### drm — Digital Radio Mondiale (DRM30)
Our decoder: Sync, mode detection (A–D), equaliser, QAM demapping and Viterbi work. The pilot lattice, the cell partition, puncturing, interleaving and the FAC/SDC bit layouts are a self-consistent stand-in, not the ES 201 980 tables. It therefore decodes only its own synthetic signal, never real air. Missing as well: MLC, the long interleaver, xHE-AAC, text messages, Journaline and mode E.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| SDRangel `modemdrm` + `modemdr` (f4exb/sdrangel) | GPL-3.0-or-later (header "version 3 … or any later", every modemdrm file checked is recent; gh GPL-3.0) | YES | C++, no Qt, dependency-light | active | Exact ES 201 980 V4.3.1 cell maps for every mode and occupancy, **A–E** (`drmcellmap.cpp`); FAC/SDC/MSC exactly per the standard; MLC with 16/64-QAM, EEP and UEP, iterative 64-QAM refinement; short and long cell interleaving; SDC entities (labels, time, language and country, AFS); text messages; xHE-AAC superframe parsing; MOT slideshow and Broadcast Website; Journaline; SPI; I/Q-swap detection | The README cites "supplied legacy DRM+ vectors", but none are in the repo | **Top port: replaces all of our stand-in tables.** Port `drmcellmap`, `drmfac`, `drmsdc`, `drmmsc`, `drminterleaver`, `drmconvolutional` and `drmaudioframing` (about 400 kB of C++). **Do not take its audio backend**: it uses FDK-AAC, whose license is not AGPL-compatible. Keep faad2 for AAC. For xHE-AAC, look at FFmpeg's native USAC decoder (LGPL-2.1-or-later, FFmpeg 7.1 and later; not verified in this survey) |
| Dream (SourceForge project "drm"; GitHub mirror godarklight/dream; active fork danielantoniazzi/dream-drm) | GPL-2.0-or-later (gh GPL-2.0; header "version 2 … or (at your option) any later") | YES | C++ | mirror stale, fork active | The reference open DRM receiver. Also a **DRM transmitter that writes a WAV/IQ file**, which can make standard-conformant test signals offline | **SourceForge `samples/DRM sample recordings`**: 21 real on-air recordings, FLAC, 1–27 MB each. Among them: DW_ModeB with Journaline (7.5 MB), RTL with Slideshow ModeB (12.4 MB), Deutschlandradio ModeA, BBCWS648, VoiceOfRussia ModeB, RNWB ModeC, R_Nigeria Mode C with flipped spectrum, **FMGold_xHE_ModeB_9khz (xHE-AAC, 1.9 MB)**, epg.pcap.gz (16 MB). **`samples/DRM test cases`**: 12 files (offset ±60 Hz, IQ variants at 26 dB SNR, 0.6–5.4 MB). No license stated. Formats need checking (likely audio-IF or IQ FLAC) | **Use these recordings as the golden on-air tests.** Use Dream as a second reference for the tables, and its transmitter to make more vectors locally |
| drm-receiver (JvanKatwijk) | GPL-2.0-or-later (header) | YES | C++ | slow | A compact independent receiver (modes A–D, AAC) | — | Cross-check only |
| OpenWebRX (jketterl/openwebrx) / OpenWebRX+ (luarvique/openwebrx) | AGPL-3.0 (gh) | YES | Python | slow / active | DRM by running the Dream binary as an external process; no DRM signal processing of its own | — | Nothing to port (wrapping a C binary also rules out the web build) |
| libdrmplus / qt-drmplus (Opendigitalradio) | libdrmplus dual GPL-2.0 / LGPL-2.1 (COPYING); the Qt app GPL-2.0-only | lib: probably YES (LGPL-2.1 §3 allows conversion to the GPL), app: NO | C | stale (archived) | DRM+ (mode E) only | — | Skip; SDRangel already covers mode E |

Verdict: **gaps (cannot decode real air)**. Port the ES 201 980 cell maps, MLC, interleaver and SDC/FAC layouts from SDRangel `modemdrm`. Then make every Dream SourceForge recording decode as a regression test.

**Since then:** the ES 201 980 cell tables, coding, interleavers and FAC/SDC/MSC layouts are ported from SDRangel
`modemdrm`, and xHE-AAC plays through libxaac (Apache-2.0, `adapters/aac`); ignored tests run real recordings
(`real_drm_recording`, `real_xhe_aac_recording`). Text messages, Journaline and mode E are still open.

### rds — FM RDS
Our decoder: `crates/sdr-dsp/src/rds.rs` decodes PI, PTY (RDS and RBDS tables), TP/TA, PS (0A/0B), AF (methods A and B), ECC country (1A), RadioText (2A/2B) with RadioText+, CT (4A), PTYN (10A), EON (14) and long PS (15A), with the full G0 character table (ported from redsea). It corrects bursts of up to 2 bits; a corrected block is used only once it repeats, and a group whose B block needed correction counts only for its PI (a weak real station showed these corrections to be wrong now and then). Tests use synthetic groups and redsea's hex vectors. A live FM test exists, and `real_rds_recording` runs the FM receiver on a local recording (none stored).

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| redsea (windytan) | MIT (gh) | YES | C++ | active | AF method A and B, ECC/LIC (1A), PIN, PTYN (10A), Long PS (15A), EON (14A), RT+ and other ODAs (3A), enhanced RT (UTF-8), transparent data (5A), **TMC / Alert-C** with location database, RBDS call sign and PTY, the full IEC 62106 charset, BLER, **RDS2** (extra streams) | `test/components-hex.cc` (hex group vectors), `test/resources/rds2.spy`, a mock TMC location database, all MIT. The MPX `.flac` test files are 131 bytes in the tree (probably pointers, not audio) | **Port the group decoders and the charset table** (MIT is easiest), and use the hex vectors as tests |
| RDS Surveyor (ChristopheJacquet/RdsSurveyor) | LGPL-3.0-or-later (gh none; header "Lesser … version 3 … or any later") | YES | Java | active | Most ODAs, TMC with location tables, EON, RT+ | Reads RDS Spy logs | Reference for the ODA list |
| RDS Surveyor 2 (ChristopheJacquet/RdsSurveyor2) | GPL-3.0 (gh) | YES | TypeScript | active | Aims at all RDS and **RDS2** features and many ODAs; RDS Spy, MPX and IQ file playback | Sample-file playback (none checked) | Reference for RDS2 and the `.spy` log format, to use as test input |
| SDRangel BFM demod (`rdsparser`, `rdstmc`) | GPL-3.0-or-later (header) | YES | C++ | active | TMC event text tables (114 kB) | — | Alternative TMC event source |
| gr-rds (bastibl) | GPL-3.0 (gh) | YES | C++ | active | Basic TMC (8A) | — | None beyond redsea |
| fmlist_scan (hayguen) | GPL-3.0 (gh) | YES | Shell | active | FM band scan with RDS logging (uses redsea) | — | Idea for the planned FM/RDS station-list scan |

Verdict: **gaps**. From redsea, port the AF list, ECC, PTYN, EON, RT+, Long PS, the Annex E charset and the RBDS PTY table. TMC comes after that. Its location tables are third-party data and must be downloaded on request, never bundled.

**Since then:** TMC (ALERT-C in group 8A) is decoded too (`crates/sdr-dsp/src/rds/tmc.rs`). RDS2 is still open.

### cellscan — clock calibration from GSM (and LTE)
Our decoder: GSM: FCCH and SCH (BSIC); the offset gives ppm, with CLI band scans of E-GSM, GSM900/850, DCS and PCS. LTE: PSS/SSS cell search at 1.92 MS/s for ppm. Below about 10 dB SNR the LTE search can pick the wrong 200 Hz multiple, and no MIB is decoded. Tests are synthetic only; no stored real capture.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| kalibrate-rtl (steve-m), kalibrate-hackrf (scateu) | BSD-2-Clause (gh) | YES | C++ | stale | Nothing: FCCH-only ppm, which we already match | — | None |
| LTE-Cell-Scanner (JiaoXianjun fork; original Evrytania) | AGPL-3.0 (gh) | YES | C / C++ | slow (fork) / stale | **PBCH/MIB decoding** (bandwidth, PHICH, SFN, antenna ports from the CRC mask) to confirm a cell; separate carrier and sampling-clock (crystal) correction; LTE-Tracker | Matlab regression `.mat` results only | **Port PBCH/MIB**: a passing MIB CRC confirms the cell and removes the 200 Hz ambiguity |
| srsRAN 4G (srsran/srsRAN_4G) | AGPL-3.0 (gh) | YES | C / C++ | active | `ue_cell_search`, `ue_mib`, the `cell_search` example | **`lib/src/phy/phch/test/signal.1.92M.dat` (76 kB) and `signal.1.92M.amar.dat` (153 kB)**, at the same 1.92 MS/s rate as our LTE path; AGPL | Use them as LTE test vectors now |
| gr-gsm `grgsm_scanner` | GPL-3.0-or-later (SPDX header) | YES | C++ / Python | active | Band scan with ppm | see gsm | — |

Verdict: **complete for GSM; LTE has gaps**. Add PBCH/MIB from LTE-Cell-Scanner or srsRAN, and test with srsRAN's 1.92 MS/s vectors.

**Since then:** the LTE MIB and, with the whole bandwidth, SIB1 are decoded, and UMTS and 5G NR (SSB, PCI, MIB) cell search
were added (`plugins/channels/cellscan/src/{lte,umts,nr}.rs`).

### gsm — GSM broadcast cell info
Our decoder: FCCH, SCH and BCCH (CS-1). It reads SI3 and SI4, plus SI2 neighbours in bitmap-0 format only, and exports GSMTAP/pcap. Missing: an MLSE equaliser (one gain per burst), Fire-code correction, SI1, SI2bis/ter/quater, SI13 and the GPRS indicator. Tests are synthetic only; there has been no off-air test.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| gr-gsm (ptrkrysik) | GPL-3.0-or-later (SPDX header; gh NOASSERTION) | YES | C++ / Python | active | **MLSE Viterbi equaliser** (`lib/receiver/viterbi_detector.cc`), full receiver, scanner, CBCH | `ptrkrysik/test_data` (GPL-3.0, stale): `sms_multirtl_downlink_tail.cfile` (32 MB), `vf_call6_….cfile` (73 MB). **These contain real subscriber SMS and call traffic with a key.** Use the BCCH only, locally; never ship or decode the rest | **Port the MLSE equaliser** |
| libosmocore (osmocom) | GPL-2.0-or-later (SPDX `GPL-2.0+` header) | YES | C | active | `gsm48_decode_freq_list` (range 1024/512/256/128 and variable bitmap), `gsm48_rest_octets.c` (SI3, SI4 and SI13 rest octets, GPRS indicator), xCCH coding | `tests/gsm48/rest_octets_test.*` and other SI tests | **Port the frequency-list formats and the rest-octet parsers**, using the tests as vectors |
| osmocom-bb | GPL-2.0-or-later (header) | YES | C | active | Phone-side cell selection (needs Calypso phone hardware) | — | None |

Verdict: **gaps (unverified on air)**. Port the MLSE equaliser from gr-gsm and the SI2 range formats and rest octets from libosmocore. Then decode one real BCCH capture.

### Missing decoders in this area
| Signal | Band | Best open-source source (license) | Effort S/M/L | Value H/M/L | RTL-SDR can receive? | Notes / EXCLUDED reason |
|---|---|---|---|---|---|---|
| LTE cell info: PCI, MIB (bandwidth, SFN) | 700/800/900/1800 MHz | srsRAN 4G `ue_mib` (AGPL-3.0); LTE-Cell-Scanner (AGPL-3.0) | M | H | Yes (MIB needs only the centre 1.08 MHz at 1.92 MS/s; 1800 MHz is near the R820T limit) | **Done** (`cellscan/src/lte.rs`). 2G is closing, so LTE becomes the main cell-identity source |
| LTE SIB1 (MCC/MNC, TAC, cell ID) and SIB12 (EU-Alert public warnings) | same | srsRAN 4G `pdsch_ue` (AGPL-3.0); NG-Scope (AGPL-3.0) as reference only | L | H | **Done for SIB1** (`cellscan/src/lte.rs`); SIB12 open. **Only for 1.4/3 MHz cells.** 10/20 MHz cells need 15.36/30.72 MS/s, which means a HackRF | Needs PCFICH, PDCCH with SI-RNTI, PDSCH and a turbo decoder. Only SI-RNTI and broadcast; never C-RNTI or paging (as with GSM). LTESniffer and NG-Scope user tracking: EXCLUDED (subscriber data) |
| NB-IoT anchor cell (MIB-NB, PCI) | in LTE bands | srsRAN 4G `cell_search_nbiot` (AGPL-3.0); test `signal_nbiot_*.bin` (15–300 kB) | M | L | Yes (180 kHz) | Cheap once LTE MIB exists |
| 5G NR SSB: PCI, SSB index, MIB | n28 700 MHz, n78 3.5 GHz | srsRAN 4G `sync/ssb.c` + `phch/pbch_nr.c` (AGPL-3.0); py3gpp (AGPL-3.0, active); NR-Scope (AGPL-3.0) for SIB1 | M (SSB + MIB), L (SIB1) | M | **SSB and MIB done** (`cellscan/src/nr.rs`); SIB1 open. Barely: SSB is 3.6 MHz at 15 kHz SCS, which needs at least 3.84 MS/s, so not reliable on RTL-SDR. HackRF yes. n78 is out of RTL range | **Real recordings:** catkira/open5G_rx `tests/` (AGPL-3.0): `763450KHz_7680KSPS_low_gain.sigmf` (22.7 MB), `772850KHz_3840KSPS_low_gain.sigmf` (5.3 MB), `3627MHz_30720KSPS_short.sigmf` (24.6 MB). Also srsRAN `ue_dl_nr_*.dat` (46 kB each). free5GRAN (Apache-2.0, stale) has a cell scanner too. OCUDU (the former srsRAN Project) is a gNB under a BSD-3 variant (GitLab API), transmit side |
| UMTS / WCDMA cell info (scrambling code, BCH) | 900/2100 MHz | No maintained open receiver found; OpenBTS-UMTS (AGPL-3.0, NodeB side) for codes and channel coding | L | L | Partly (5 MHz signal, 2.4 MS/s too narrow for a full decode) | **Cell search done** (scrambling code, RSCP; `cellscan/src/umts.rs`), no BCH. 3G is largely switched off in Denmark and Europe |
| DAB data: SPI/EPG, Journaline, DL Plus, TII, announcements, packet mode | Band III | SDRangel `modemdr` / `modemdab` (GPL-3.0+); AbracaDABra app layer (MIT) | M | M | Yes | **Done** except Journaline (see the dab row). TII names need a transmitter list: download only. TPEG over DAB: no open decoder found |
| RDS ODAs: RT+, EON, AF, ECC, PTYN, Long PS; TMC (Alert-C) | 87.5–108 MHz | redsea (MIT); RDS Surveyor (LGPL-3.0+); SDRangel rdstmc (GPL-3.0+) | S (ODAs), M (TMC) | M | Yes | **Done**, TMC included. TMC location tables are third-party data, published per country: download only. Check the Danish table's terms |
| RDS2 (extra subcarriers 66.5 / 71.25 / 76 kHz, logos) | 87.5–108 MHz | redsea (MIT); RDS Surveyor 2 (GPL-3.0) | M | L | Yes | Few stations send it. Needs MPX kept to about 80 kHz |
| DRM+ (mode E, 100 kHz) | VHF bands I–III | SDRangel `modemdrm` (GPL-3.0+) | S once DRM30 real tables are in | L | Yes | No Danish transmitters. Comes almost free with the DRM port |
| xHE-AAC audio (DRM) | HF | FFmpeg native USAC decoder (LGPL-2.1+; verify version) | M | M | n/a | **Done** with libxaac (Apache-2.0, `adapters/aac`). FDK-AAC (used by SDRangel and Dream) is not AGPL-compatible: do not use it |
| AM stereo C-QUAM | MW | gr-cquam (spithash, GPL-3.0, slow) | S | L | With direct sampling or an upconverter | Few stations left, none in Denmark |
| FM SCA subcarriers | FM | — | — | — | — | **Already in RustSDR** (`radio` WFM `Sca` option); FM stereo too |
| DVB-T2 | UHF | sdr_receiver_dvb_t2 (Oleg-Malyutin, GPL-3.0, active) | L | H (Denmark broadcasts DVB-T2) | No (needs 8 MHz, so a HackRF) | Group E; RustSDR has T2 P1 detection in `dvbt/src/p1.rs` |
| ATSC 1.0 | VHF/UHF (North America) | GNU Radio gr-dtv ATSC receiver (GPL-3.0) | L | L | No (6 MHz) | Not used in Europe |
| ISDB-T (incl. 1-seg) | UHF (Japan / South America) | gr-isdbt (git-artes, GPL-3.0-or-later via header, slow) | L (full), M (1-seg) | L | 1-seg yes (430 kHz) | Not used in Europe |
| HD Radio (NRSC-5) | FM/AM (North America) | nrsc5 (theori-io, GPL-3.0-or-later via LICENSE + header, active) | M (data only) | L | Yes | **EXCLUDED: audio** (HDC is a proprietary codec). Station info (SIS), PSD titles and LOT images are data and could be decoded, but there is no HD Radio in Europe |
| CMMB | UHF (China) | No open receiver found | — | L | — | **EXCLUDED**: service shut down, no source |
| GSM CBCH cell broadcast (public warnings) | GSM 900/1800 | gr-gsm (GPL-3.0+) | S | L | Yes | Broadcast, not subscriber data. Warnings in Denmark go mainly over LTE/5G |

Sources read: the GitHub API (licenses, trees, READMEs), the SDRangel `modemdab`, `modemdrm` and `modemdr` READMEs and file headers, the redsea wiki ("Supported RDS features"), the Dream SourceForge `samples/` listings, the GitLab API for OCUDU, and web searches for UMTS/NR tools and for DAB/DRM recordings.

## Platforms and tools from an SDR board's support list

The list matches the HAMGEEK E310 (AD9361 + Zynq 7020, 70 MHz to 6 GHz, 2 TX / 2 RX). Its host-side list is
GNU Radio, SDR#, SDRangel, Gqrx, Matlab Simulink, DragonOS, SigDigger and STASAGEN. Its on-board list is
openwifi, srsRAN, Open5G-PHY and gps-sdr-sim. Source: a third-party review (hamradio.my/?p=11900) that quotes
the vendor page. I could not open the vendor page itself.

How I checked: licenses come from `gh api repos/<o>/<r> --jq .license.spdx_id`, plus the LICENSE file or a
source header where noted. "Maintained" comes from `pushed_at` (or the GitLab last activity), written as active,
slow or stale. Repo claims were checked by grepping the RustSDR code and docs.

### Receive and platform

| Item | What it is | License (verified how) | AGPL-OK | Maintained | Relevance to RustSDR receive | Action |
|---|---|---|---|---|---|---|
| **openwifi** (open-sdr/openwifi) | Full 802.11a/g/n Wi-Fi stack: an FPGA baseband (Verilog, on Zynq + AD9361) plus a Linux mac80211 driver. | AGPL-3.0 (gh spdx) | yes | active | **Indirect.** Its receiver runs in FPGA logic, not on a PC, so it cannot be ported straight to RustSDR. The receiver core is **openofdm** (open-sdr/openofdm, Apache-2.0, active; the original jhshi/openofdm is slow). Its documentation explains short- and long-preamble sync, channel estimation, pilot phase tracking and the Viterbi stage clearly. | Read the openofdm docs for the algorithm only. For code, port the receiver from FutureSDR (next row). |
| ↳ **FutureSDR** `examples/wlan` (FutureSDR/FutureSDR) | Rust SDR framework. Its WLAN example is an 802.11a/g/p OFDM receiver and transmitter: sync_short, sync_long, frame_equalizer, viterbi_decoder, decoder and mac, about 100 KB of Rust in total. It is by the author of gr-ieee802-11. | Apache-2.0 (gh spdx) | yes | active | **Best source for a Wi-Fi receive decoder.** It is already Rust, needs only an algorithm port and no C++ translation. It also has zigbee, lora, m17, adsb and cw examples. | Port the RX half if a Wi-Fi decoder is wanted. Effort M, value M/L. |
| ↳ **gr-ieee802-11** (bastibl) | GNU Radio 802.11a/g/p OFDM transceiver: the reference that FutureSDR ported. | GPL-3.0 (gh spdx) | yes | active | Same receiver in C++. It publishes example captures in its README and wiki (not checked). | Cross-check only. |
| ↳ bladeRF-wiphy (Nuand) | 802.11 modem in VHDL for the bladeRF 2.0 FPGA. | GPL-2.0 per spdx. The VHDL header says "version 2 … or (at your option) any later version", so it is GPL-2.0-or-later. | yes | active | FPGA only. Its `matlab/` folder holds a reference model. | None. |
| **srsRAN** (srsRAN_4G; srsRAN_Project) | 4G: eNB, UE and EPC. 5G: gNB CU/DU. | srsRAN_4G: AGPL-3.0 (gh spdx). srsRAN_Project is **archived**. Its README says development moved to **OCUDU** (gitlab.com/ocudu/ocudu). The OCUDU LICENSE file is BSD-3-Clause style (GitLab reports it as "BSD 3-Clause Open MPI variant"). | yes / yes | 4G active; Project archived; OCUDU active | Cell search, PSS/SSS, MIB and SIB1 decoding (srsUE `cell_search`, `cell_measurement`, `pdsch_ue` examples). Another agent covers cellular receive. RustSDR already has `plugins/channels/cellscan`. | Leave to the cellular agent. Transmit side: Part 2. |
| **Open5G-PHY** | Most likely **catkira/open5G_phy**: a "resource-efficient, synthesizable 5G NR lower PHY in Verilog", UE side (PSS/SSS detection, PBCH), for Zynq + AD9361. Its README says the client tools were dropped over licensing, and an issue reports that the companion repos are gone. A second, less likely candidate is SourceForge "open5G" (C++/GNU Radio GSCN scanner, license not checked). Other names that fit: OpenAirInterface 5G PHY, whose LICENSE file is the OAI "Collaborative Standards Software License v1.0", which is **not** on the allowed list. NVIDIA Aerial is a proprietary SDK. | catkira/open5G_phy: AGPL-3.0 (gh spdx). OAI: CSSL v1.0 (LICENSE file). | open5G_phy yes; OAI **no** | open5G_phy: slow, archived. OAI: active. | Low. FPGA only, and 5G SSB receive is the cellular agent's area. | None. Mention only. |
| **gps-sdr-sim** (osqzss) | Command-line tool that turns a GPS broadcast ephemeris (RINEX nav) and a position or trajectory into GPS L1 C/A baseband IQ. | MIT (gh spdx) | yes | slow, **archived** (read-only) | **Receive-side test source** for `plugins/channels/gnss`: see the note below. | Use offline to make test files. Never transmit. Optional one-line fix: accept `.bin` or `cs16` in the GNSS capture test (see note). |
| **GNU Radio** | Flow-graph DSP framework (C++/Python). | GPL-3.0 (gh spdx) | yes | active | Reference blocks: gr-digital (Costas loop, symbol_sync, constellation receiver), gr-dtv (DVB-T receive; DVB-T2 is transmit only there), gr-filter. Out-of-tree modules: **gr-satellites** (GPL-3.0, active; many satellite telemetry formats and FEC), gr-ieee802-11 (above), **gr-lora_sdr** (GPL-3.0, active), **gr-gsm** (spdx NOASSERTION, COPYING is GPL-3.0, header `SPDX GPL-3.0-or-later`, active), gr-rds (GPL-3.0, active), gr-inspector (GPL-3.0, slow; signal detection and OFDM parameter estimation). Recordings: **daniestevez/satellite-recordings** (Unlicense, about 70 MB repo, many satellite IQ and WAV files): good test vectors. | **File formats:** a GNU Radio `.cfile` is headerless interleaved complex float32, which is the same as RustSDR's `cf32`. **Since then both are done:** `plugins/devices/file/src/lib.rs` maps `.cfile` to cf32 and reads `.sigmf-meta`/`.sigmf-data` pairs, and recordings can be written as SigMF. | Done: (1) Map `"cfile"` to Cf32 (one line). (2) Read `.sigmf-meta` (core:datatype ci16_le / cf32_le / ci8 / cu8, core:sample_rate, captures[0].core:frequency) with serde_json, which is already a dependency. Effort S, value H: SigMF is the common exchange format (GNU Radio, gqrx's I/Q tool, SDRangel `sigmffilesink`, SigDigger, MATLAB). The spec is CC-BY-SA-4.0 text; implement from the spec. |
| **SDR#** (Airspy SDRSharp) | Windows receiver, closed freeware. | Proprietary | no | active | Feature and UI reference only. Plugins are mostly closed DLLs. A short search found no plugin with a verified compatible license worth porting. Old SDR# sources were reportedly MIT with Ms-RSL DSP parts (unverified, and Ms-RSL is not open source). | None (reference only). |
| **SDRangel** (f4exb) | Rx/Tx SDR suite: 50+ RX and 20+ TX channel plugins plus shared modem libraries. | GPL-3.0 (gh spdx) | yes | active | **Highest-value code source now that code may be read.** See the note below. | Port in the order given in the note. |
| **Matlab Simulink** | Proprietary modelling and simulation. | Proprietary | no | n/a | Interoperability only. MATLAB reads raw binary (fread) and SigMF through community readers, and writes `.mat`. | Use SigMF (cf32_le) as the exchange format; that covers MATLAB too. Skip `.mat`. If ever needed, sigutils `src/sigutils/matfile.c` (LGPL-3.0) is a small MAT v5 writer to port. |
| **Gqrx** (gqrx-sdr) | GNU Radio receiver with one demodulator, RDS, AFSK1200, rigctl remote control and UDP audio. | GPL-3.0 (gh spdx) | yes | active | RustSDR already has RDS (`docs/decoders/rds.md`), AFSK1200/APRS (`plugins/channels/aprs`) and a rigctl server on 7356 (`crates/sdr-rigctl`). Worth porting now that code may be read: **`src/dsp/correct_iq_cc.cpp`** (IQ imbalance / image correction; since then RustSDR has its own IQ balance, ported from rustradio, `crates/sdr-dsp/src/filter.rs`), and the noise blanker and AGC only to compare with RustSDR's own. Gqrx's rigctl extensions (`RDS`, `RECORD`, I/Q record start/stop, `AOS`/`LOS`) were gaps; since then `crates/sdr-rigctl` answers them. Its I/Q tool writes SigMF. | Done: IQ balance, the rigctl RDS, record and AOS/LOS verbs, the SigMF reader. |
| **STASAGEN** | **Not found.** Nothing on the web, GitHub repos or GitHub code. The review only calls it "a signal generator framework for testing". It may be a vendor tool or a misspelling. | unknown | no (unverified) | unknown | None found. | None. Ask the board vendor if it matters. |
| **DragonOS** (cemaxecuter) | Ubuntu-based SDR distribution (Noble 24.04, FocalX 22.04, Focal 20.04, Pi64), hosted on SourceForge (no GitHub repo). | Distro of mixed third-party licenses. No code to port. | n/a | active (current Ubuntu builds listed on SourceForge) | Bundles tools RustSDR already covers: GNU Radio, Gqrx, SDR++, SDRangel, multimon-ng, rtl_433, dump1090, rtl-ais, acarsdec, dumpvdl2, DSD-FME, SatDump, gr-gsm, LTESniffer, SigDigger, inspectrum, Gpredict, RTLSDR-Airband. Also bundles transmit tools that RustSDR excludes: OpenBTS, YateBTS, HackRF GPS sim. NRSC5 is excluded too (HD Radio codec). | **Getting in:** no formal process. New tools are suggested through SourceForge tickets or by contacting cemaxecuter, who adds them per release. A separate PPA is used for upgrades. Make it easy: a `.deb` or AppImage for amd64 and arm64 with a stable download URL and a one-line install. Then open a SourceForge ticket. |
| **SigDigger** (BatchDrake) + suscan + sigutils | Qt signal analyser. Channel detector, **PSK/FSK/ASK inspectors** (carrier and clock recovery, equaliser, constellation, symbol view), baud-rate estimation, cyclostationary spectrum sources, recording and SigMF. | SigDigger LGPL-3.0, suscan LGPL-3.0 (gh spdx). sigutils: gh spdx GPL-3.0, but source headers (e.g. `clock.c`) say LGPL-3.0 "version 3". Both are allowed. | yes | SigDigger active, suscan active, sigutils slow | **Directly fills gaps in Identify.** See the note below. | Port the estimators and the PSK inspector chain (note). |

### Note: Wi-Fi receive from SDR IQ
- **Which radios can do it:**
  - A 20 MHz channel needs 20 MS/s, so among RustSDR's must-have radios only the HackRF can receive it.
  - RTL-SDR cannot: it is about 3 MS/s at most, and it does not tune to 2.4 or 5 GHz.
- **Which frames:**
  - Beacons are always sent in non-HT (legacy) formats, so 802.11n HT decoding is not needed for SSIDs.
  - At **5 GHz**, beacons are OFDM at 6 Mb/s, which FutureSDR and gr-ieee802-11 already decode.
  - At **2.4 GHz**, many APs still send beacons as **802.11b DSSS at 1 Mb/s** (Barker DBPSK, 11 Mchip/s). Neither of those receivers handles DSSS. That would be RustSDR's own textbook despreader (effort S/M). No maintained compatible source was verified.
- **Rules:**
  - Follow `crates/sdr-app/src/ui/devmon.rs` (Wi-Fi shown as "Wi-Fi #N", no addresses kept) and the Bluetooth hashed-identity rule: hash BSSIDs and MACs, never store them.
  - Encrypted payloads stay opaque.
- **Overlap:** devmon already shows Wi-Fi activity through the OS and monitor-mode dongles, so an SDR decoder adds little. Value M/L.

### analysis — Identify and signal analysis, compared with SigDigger
RustSDR (`plugins/channels/analyser/src/lib.rs`, `crates/sdr-app/src/ui/analysis.rs`) measures SNR, occupied
bandwidth, envelope variation, OOK pulse and gap clusters, FSK tones and shift, and duty cycle. When surveyed it estimated a
**symbol rate only from pulse or tone timing**, and its guess was one of OOK, 2-FSK, AM, FM, "FM / PSK (constant
envelope)" or carrier, with no PSK order, no PSK baud estimate, no constellation or eye view, and no inspector.
**Since then:** the analyser gives the PSK order from the x², x⁴ and x⁸ spectra, the cyclostationary cycle frequency and
guesses like "QPSK at 2400 Bd", and the Workbench Analyse page (`crates/sdr-app/src/ui/analyse.rs`) has constellation,
eye, cyclostationary and autocorrelation plots.

What to port, in order:
1. **Baud-rate estimators**, from suscan `analyzer/estimators/` and sigutils `detect.c`:
   - `fac.c`: autocorrelation-based.
   - `nonlinear.c`: nonlinear-differentiation method. It finds PSK/QAM symbol rates, which pulse timing cannot.
2. **Spectrum sources**, from suscan `analyzer/spectsrcs/`:
   - `exp-2.c`, `exp-4.c`, `exp-8.c`: signal raised to the 2nd, 4th or 8th power. The carrier line that appears gives the PSK order and the carrier offset.
   - `cyclo.c`, `fmcyclo.c`: cyclostationary spectra.
   - `timediff.c`, `fmspect.c`, `pmspect.c`.

   These would let "FM / PSK" become "BPSK / QPSK / 8PSK at N baud". Effort S/M, value H.
3. **PSK inspector chain**, from suscan `analyzer/inspector/impl/psk.c` (with sigutils `pll.c` Costas, `clock.c` Gardner, `equalizer.c` CMA). It adds a live constellation and soft-symbol view in Identify, and saves symbols to a file. The fsk.c and ask.c inspectors add FSK and ASK demodulation to bits for unknown signals. Effort M, value H.
4. Optional: the `multicarrier.c` OFDM parameter estimate. gr-inspector (GPL-3.0) also has one.

### Note: SDRangel code worth reading (RX)
RustSDR had none of these when surveyed (checked by grep of `plugins/` and `crates/`). Since then VOR/ILS, PSK31, the DRM
tables, time-signal clocks, end-of-train, DJI DroneID, channel power, heat maps and the SID chart are built; DVB-T2,
FreeDV, radio astronomy and noise figure are still open:
- **DVB-T2 receive.** `modemdvb/dvbt2*.cpp`, about 470 KB: OFDM, demap, LDPC with SIMD kernels, BCH, TS. The `demoddvb` plugin now also does DVB-S/S2/S2X. Value **H**: Danish terrestrial TV is DVB-T2-only, and RustSDR's finder detects T2 but cannot list programmes. Effort L.
- **DRM tables.** RustSDR's DRM receiver uses a self-consistent placeholder for the pilot-lattice, QAM, puncturing and cell tables (KNOWLEDGE.md provenance, `shortcut:`). The exact tables could come from SDRangel's `modemdrm`. Value H, effort M.
- **VOR** (`demodvor`, `demodvormc`, feature `vorlocalizer`) and **ILS** (`demodils`): aviation navigation aids. Value M, effort S/M.
- **PSK31** (`demodpsk31`). Value M, effort S.
- **FreeDV** (`demodfreedv`). RustSDR has Codec 2 at 3200 and 1600 bit/s only (`crates/sdr-vocoder/src/codec2.rs`), so FreeDV also needs the 700-mode codec plus the OFDM modem. Value M, effort M/L.
- **WEFAX / HF fax** (`demodwefax`). Value M, effort S.
- **Time-signal clocks** (`demodradioclock`: DCF77, MSF, TDF, WWVB). Value M, effort S.
- **End-of-train** (`demodendoftrain`). Value L, effort S.
- **DJI DroneID** (`demoddroneid`, O2/O3 links only; O4 is encrypted). It carries the pilot's position, so it needs the same hashed-identity care as Bluetooth. Value M, effort M.
- **Measurement tools:**
  - `noisefigure` (needs a noise source)
  - `radioastronomy`
  - `channelpower`
  - `heatmap`
  - `chanalyzer` (scope and constellation for Identify)
  - feature `sid` (sudden ionospheric disturbance)
- **Already in RustSDR**, so cross-check only:
  - ADS-B, AIS, ACARS/VDL2, APT
  - DAB, DSC, NAVTEX, RTTY, FT8
  - Packet/APRS, pager (POCSAG/FLEX)
  - radiosonde (RS41), SELCAL
  - M17, DSD digital voice, ChirpChat/LoRa, Meshtastic
  - Inmarsat C, 802.15.4/Zigbee

  MeshCore is decoded too (`plugins/channels/lora/src/meshcore.rs`).
- **HFDL:** not in SDRangel. Use dumphfdl (another group).

### Note: gps-sdr-sim as a GNSS test source (offline, no RF)
- **What it produces:**
  - Output: headerless interleaved IQ at baseband (zero IF, centred on 1575.42 MHz).
  - Default format: `-b 16`, signed 16-bit, i.e. RustSDR `cs16`. `-b 8` gives signed 8-bit (`cs8`). `-b 1` packs 4 samples per byte, which RustSDR cannot read.
  - Default rate: 2.6 MS/s (`-s`).
  - Inputs: a RINEX GPS nav file (`-e`; the repo ships `brdc0010.22n`, 270 KB) plus a static position (`-l lat,lon,h`) or a 10 Hz trajectory.
  - Coverage: GPS L1 C/A only, no Galileo or GLONASS.
- **Size:** use `-b 8 -d 60` for about 312 MB, which covers two full 30 s navigation frames. Keep it out of the repo.
- **Reading it in RustSDR:**
  - The file source reads it as `gpssim.bin?fmt=cs8&rate=2600000&freq=1575420000`; the `fmt=` override already exists in `plugins/devices/file/src/lib.rs`.
  - `plugins/channels/gnss/tests/capture.rs` loads only `.cu8`. Teaching it `cs8`/`cs16`, or converting the file once, makes it a ready regression test.
- **Why it helps:** GNSS today is "tested on synthetic signals and the demo radio only" (`docs/decoders/gnss.md`). gps-sdr-sim adds real ephemerides, real geometry, Doppler, ionosphere delay and a known true position. A position fix that matches the `-l` input is a strong end-to-end check before a real antenna is tried.
- **Rules:**
  - Generate the file locally, on the user's request only.
  - Fetch the RINEX nav file on request, never bundle it (third-party-data rule).
  - Never send it to a transmitter.

## TODO.md items: decoders, JS8Call, security research, open questions

This does not repeat the decoder sections above ("survey"). Where the survey already names the source, the row says "survey § x" and adds only what the survey lacks: the exact file, a licence check it skipped, or a test file.

Licences were checked with `gh api repos/<o>/<r>/license --jq .license.spdx_id`. Where that gave GPL-2.0, NOASSERTION or nothing, the file header was read too:
- **GPL-2.0-or-later (header read):** `g4klx/YSFClients` `YSFGateway/GPS.cpp`; `EliasOenal/multimon-ng` `multimon.h`; `merbanan/rtl_433` `src/devices/tpms_ford.c`; `osmocom/rtl-sdr` `src/librtlsdr.c` and `src/tuner_r82xx.c`; `rtlsdrblog/rtl-sdr-blog` `src/tuner_r82xx.c`; `wb2osz/direwolf` `src/fx25_rec.c`; `wireshark/wireshark` `packet-zbee-security.c` (SPDX); `M17-Project/libm17` (README SPDX).
- **GPL-3.0-or-later (header read):** `boatbod/op25` (no repo licence; `dmr_cai.cc` header); `git-artes/gr-tempest` (no repo licence; `lib/sampling_synchronization_impl.cc` header); `wmbusmeters` `src/wmbus.cc`; SDRangel `demod802.15.4` (header).
- **LGPL-2.1-or-later (header read):** Hamlib `src/rig.c`; FFmpeg `libavcodec/aac/aacdec_usac.c`.
- **Other permissive:** `xaelsouth/rtl-wmbus` is BSD-2-Clause (no repo licence; `rtl_wmbus.c` header). `emidan19/deep-tempest` has a GPL-3.0 COPYING file. `hsivonen/encoding_rs` is `(Apache-2.0 OR MIT) AND BSD-3-Clause` (from Cargo.toml). Natural Earth is public domain (LICENSE.md).
- **Not usable:** `mysensors/MySensors` (header "version 2", GPL-2.0-only). `Jeija/renard`, `librenard` and `renard-phy` (Sigfox) have no licence. `merbanan/rtl_433_tests` has no licence: use it locally and never commit it. MMDVMHost `DMRTrellis.cpp`, `DMRTA.cpp`, `YSFPayload.cpp` and `P25Trellis.cpp` are GPL-2.0-only (survey). dsd-neo `edacs-bch3.c` is non-commercial (survey).
- **Already verified in the survey and reused here:** SDRTrunk (GPL-3.0-or-later headers), dsd-neo (GPL-3.0-or-later), osmo-tetra (AGPL-3.0), GopherTrunk (Apache-2.0), xng (gh now reports Apache-2.0; the crates say MIT OR Apache-2.0), PocketSDR and RTKLIB (BSD-2), welle.io (GPL-2.0-or-later), gr-gsm (GPL-3.0-or-later), libosmocore (GPL-2.0-or-later), Dream (GPL-2.0-or-later).

Kinds:
- **research:** an open-source project or a public document answers it.
- **engineering:** plain work.
- **hardware:** needs a radio or antenna we lack.
- **excluded:** against PURPOSE.md or TRANSMISSION.md.

### 1. Hardware checks: decoders on air and spec open questions

| TODO item / shortcut (file:line) | Kind | Where to look | License | AGPL-OK | What it settles / what to port | Test data (licence) |
|---|---|---|---|---|---|---|
| M17 voice against a real capture (levels, frame order) | research | dsd-neo `tests/fixtures/iq/m17_lsf_offair.iq`, `m17.iq`; libm17 (framing cross-check) | GPL-3.0 / GPL-2.0-or-later | yes | Real LSF and stream frames. Checks the levels, the FN order and the LSF CRC without a radio | `m17_lsf_offair.iq` (GPL-3.0, dsd-neo) |
| P25 Phase 2 on a real system; NXDN control channel on a real site | research | dsd-neo fixtures `p25p2_cc.iq`, `nxdn48.iq`, `nxdn96.iq`; OP25 `p25p2_tdma.cc` | GPL-3.0 / GPL-3.0-or-later | yes | The first P25p2 and NXDN control-channel frames that are not our own synthesis. The fixtures are not labelled real or synthetic, so check their JSON sidecars | dsd-neo fixtures (GPL-3.0) |
| Trunked DMR/P25/NXDN: call following, LRRP; Cap+/Con+/XPT/LRRP `[U]` | research + hardware | SDRTrunk `module/decode/dmr/message/data/csbk/motorola/CapacityPlusSiteStatus.java`, `ConnectPlus*Grant.java`, `ConnectPlusTerminateChannelGrant.java`, `csbk/hytera/HyteraXPTSiteState.java`, `lc/shorty/*`, `ip/mototrbo/lrrp/token/*` | GPL-3.0-or-later | yes | Settles every vendor layout (rows in the dmr debt table below). Following a call live still needs a trunked site in range | Tier III: dsd-neo `dmr_t3_cc.iq` (GPL-3.0), GopherTrunk `dmr-t3-cc.cfile` (Apache-2.0). No public Cap+/Con+/XPT IQ found: needs our own capture |
| Real off-air digital voice: DMR, dPMR, NXDN, P25, YSF, D-Star, M17 | research | survey § digital (dsd-neo fixtures, GopherTrunk real DMR simplex) | GPL-3.0 / Apache-2.0 | yes | Already mapped in the survey. Add one ignored test per mode, the way `real_rs41_recording` works | GopherTrunk `dmr-directmode-446500-*.cs16` (Apache-2.0, real) |
| DAB slideshow on a real station (MOT `[unverified]`); first real DAB and DVB-T decode | done for DAB (label, audio and slideshow on air); DVB-T open | MOT: EN 301 234 and TS 101 499 PDFs in `williamyang98/DAB-Radio` `docs/`; SDRangel `modemdr`. DVB-T: survey § dvbt | MIT / GPL-3.0 | yes | Resolves the MOT field layouts from the standard. A live decode needs a Band III / UHF antenna | gr-dtv `adv16.cfile`/`adv64.cfile` (no licence, local only). No public DAB IQ with a licence: record a 2.048 MS/s Band III capture |
| STD-C: one real capture end to end | done (golden test on the xng slice) | xng `tests/data/stdc_egc_14s.i16` (survey § stdc) | Apache-2.0 / MIT | yes | End-to-end EGC check without an L-band patch | sigidwiki slice (CC BY-SA) |
| TPMS on a real car: polarity, Kia check, SMD3MA4/NIS315G3 scale, 315 MHz | research | `merbanan/rtl_433_tests` `tests/tpms_*`; rtl_433 `tpms_kia.c`, `tpms_nissan.c` | tests: none; rtl_433 GPL-2.0-or-later | tests: local only | Real `.cu8` captures with expected JSON settle polarity per family and the Kia 3-bit question (tpms.md open questions 1, 2, 4) | rtl_433_tests (no licence, never commit) |
| GNSS with an active L-band antenna; DRM on an HF path | hardware | Active L-band antenna with bias-T; HF antenna (direct sampling or upconverter). Offline first: survey § gnss and § drm | — | — | Live reception only. The decoders can be checked offline first | GNSS-SDR CTTC file, PocketSDR `sample/` (BSD-2); Dream SourceForge recordings (no licence, local) |
| GPS/Galileo/GLONASS: navigation messages on a real capture (fix, week, time) | research | PocketSDR `sample/L1_*_I.bin`; RTKLIB `src/rcvraw.c` (`decode_frame`, `decode_glostr`) as the field oracle | BSD-2-Clause | yes | Subframe fields, scale factors, the GLONASS string layout and the week number from a real capture (gnss debt rows) | PocketSDR samples (BSD-2); CTTC 4 MS/s (no licence, local) |
| ADS-B with a 1090 MHz antenna | hardware | 1090 MHz antenna. Offline: antirez `testfiles/modes1.bin` (survey § adsb) | BSD-3 | yes | Live reception only | `modes1.bin` (BSD-3) |
| Remote ID real drone/test app; Wi-Fi vendor type 0x0D | research | opendroneid-core-c `libopendroneid/wifi.c` (survey § remote_id: type 0x0D confirmed) | Apache-2.0 | yes | **Settled:** 0x0D is right. Remove the shortcut and port the core's test frames. A phone test app can stand in for a real drone | core-c `test/` (Apache-2.0) |
| Two unknown FSK groups at 868 MHz (~79, ~50 kbit/s) | engineering | Our own RTL-SDR, then rtl_433 `-A` analyser and URH on the recording | rtl_433 GPL-2.0-or-later | yes | Record 60 s at 868.3 MHz and compare with rtl_433's 868 MHz FSK families. Name a protocol only when its sync word matches | own recording |
| RTL-SDR spec open questions: PLL lock, LO below 27.66 MHz, R0x05 bit 7 | research + hardware | Compare `osmocom/rtl-sdr` `src/tuner_r82xx.c` with `rtlsdrblog/rtl-sdr-blog` `src/tuner_r82xx.c` (bit 7, R0x06/R0x17, PLL lock loop) | GPL-2.0-or-later (both) | yes | The code gives the candidate values. The dongle on hand decides. The V4 variants need a Blog V4, which we lack | — |

### 2. Decoders

| TODO item / shortcut | Kind | Where to look | License | AGPL-OK | What it settles / what to port | Test data (licence) |
|---|---|---|---|---|---|---|
| Work through survey § What to do first | research | survey | — | — | Already mapped | — |
| Missing decoders from the survey (LoRa APRS, LTE, 406 MHz, cubesats, aero, MDC/MPT, DAB SPI/TII, RDS, 868 FSK) | done | survey § Missing decoders | — | — | Already mapped | — |
| YSF data and GPS frames | done for GPS (Data FR still open) | `g4klx/YSFClients` `YSFGateway/GPS.cpp`; DSD-FME YSF data (survey) | GPL-2.0-or-later (header read) | yes | The DT-frame GPS format and the radio-ID text. Closes `ysf.rs:6` | dsd-neo `ysf.iq` (GPL-3.0) |
| DMR confirmed data; DMR rate 1 data | done | SDRTrunk `dmr/message/data/block/DataBlock1Rate.java`, `ConfirmedDataBlock.java`, test `ConfirmedDataBlockCRCTest.java`; DSD-FME `dmr_block.c` | GPL-3.0-or-later; DSD-FME ISC/GPL-3 | yes | Rate-1 block layout, the confirmed-block serial and CRC-9. Closes `dmr.rs:591` | SDRTrunk unit-test vectors (GPL-3.0) |
| DVB-T2; watching DVB-T needs a licence-compatible video decoder | research | survey § dvbt (SDRangel `demoddvb`); ETSI EN 302 755 (free download); `cisco/openh264` | GPL-3.0; BSD-2-Clause | yes | T2 is mapped in the survey. openh264 is BSD-2 and can be used. Cisco's binary is fine; building openh264 from source is fine too | w6rz.net T2 streams (no licence, local) |
| DRM: xHE-AAC/USAC detected, not played | done (libxaac, Apache-2.0, in `adapters/aac`) | FFmpeg `libavcodec/aac/aacdec_usac.c` | LGPL-2.1-or-later (header read) | yes | A USAC decoder that is AGPL-compatible. FDK-AAC is not. Closes `drm/lib.rs:18,203` | Dream `FMGold_xHE_ModeB_9khz` (no licence, local) |
| DAB slideshow in its own packet-mode sub-channel; future trigger times | done | SDRangel `modemdr` (packet mode, MOT directory); dablin; EN 301 234 in DAB-Radio `docs/` | GPL-3.0-or-later; MIT | yes | Packet-mode reassembly and the MOT TriggerTime parameter | none public with a licence |
| LRPT uses one VCDU counter for all virtual channels | done | CCSDS 732.0-B (AOS, free); `dbdexter-dev/meteor_decode` | MIT | yes | One counter per VCID, a plain fix | survey § wxsat recordings |
| MeshCore hop labels share their numbering with node labels | done | `meshcore-dev/MeshCore` (path hash) | MIT | yes | UI numbering only | — |
| Catalogue: KNX-RF / EnOcean | done (EnOcean ERP1 in `ism`, KNX RF 1.1 in `packets/src/homeauto.rs`) | rtl_433 `enocean_erp1.c`. KNX-RF: no open decoder found; the KNX spec needs KNX Association membership | GPL-2.0-or-later | yes | EnOcean ERP1 can be ported. KNX-RF stays identify-only | rtl_433_tests `enocean` (local) |
| Catalogue: Sigfox | research (document only) | Euchner's public Sigfox protocol write-up; the `Jeija/renard` code has no licence | none | **no** (code) | Only facts from the write-up may be used; write a clean spec first | none |
| Catalogue: NRF24, DECT NR+, Matter-over-Thread, Wi-Fi beacon list | partly done: nRF24 and Thread/Matter decoders; DECT NR+ and Wi-Fi open | `BastilleResearch/gr-nordic` (nRF24); ETSI TS 103 636 (DECT NR+, free); Wireshark 802.15.4/Thread dissectors | GPL-3.0; GPL-2.0-or-later | yes | Protocol facts are available. All are at 1.9/2.4 GHz and need the HackRF | — |
| Catalogue: Z-Wave Long Range headers; wM-Bus N mode (169 MHz) | partly done: N mode except channel g; Z-Wave LR open | Z-Wave Alliance public specification package (G.9959 and LR); `Z-Wave-Alliance/z-wave-zniffer-specs`. N mode: EN 13757-4 (paid). wmbusmeters parses N1 telegrams from dongles; `rtl-wmbus` has no N mode | BSD-3 (zniffer); GPL-3.0-or-later; BSD-2 | yes | LR header fields from the Alliance spec; check whether LR is used in the EU. N mode has no open SDR PHY: write it from the standard | none |
| Catalogue: BLE 2M/coded PHY, Zigbee 868/915 BPSK, Zigbee network map | research | survey § ble_adv (Sniffle); SDRangel `plugins/channelrx/demod802.15.4` (BPSK modes) | GPL-3.0-or-later (header read) | yes | The BPSK 868/915 chip mapping and filters. The map is engineering | — |
| Catalogue: LTE MIB/SIB and band scan; BeiDou B1I | partly done: LTE MIB and SIB1; BeiDou open | survey § cellscan (srsRAN), § gnss (PocketSDR); BDS-SIS-ICD-B1I (public) | AGPL-3.0; BSD-2 | yes | Already mapped | srsRAN `signal.1.92M.dat` (AGPL) |
| Radiosondes: RS92 position; DFM/M10/M20 PTU; charts | done | survey § sonde (xng `rs92/gps.rs`, rs1729 PTU); SDRangel `demodradiosonde` for charts | MIT/Apache; GPL-3.0 | yes | Already mapped. Charts are UI work | xng `sonde_96k.cf32` |
| PSK31, FreeDV, HFDL, UAT, VOR/ILS, SELCAL, end-of-train, GSC, DCF77/MSF/TDF/WWVB, Falcon 9/RyFi, EDACS, JT65…, SITOR-B selective | partly done: PSK31, HFDL, UAT, VOR/ILS, SELCAL, end-of-train, GSC, the radio clocks and Falcon 9; the rest open | SDRangel `demodpsk31`, `demodfreedv`, `demodvor`, `demodils`, `demodselcal`, `demodendoftrain`, `demodradiopaging`, `radioclock`; SDR++ (`AlexandreRouma/SDRPlusPlus`) for Falcon 9/RyFi; survey for the rest | GPL-3.0(-or-later) | yes | Each has a GPL-3 reference. **ProVoice voice is excluded** (proprietary codec, survey). EDACS: not from dsd-neo `edacs-bch3.c` (non-commercial); use SDRTrunk | multimon-ng `gsc_*.flac` (no licence, local) |
| APRS 9600 (G3RUH), satellite packet, weather/telemetry values, APRS-IS iGate upload | done (FX.25 still open) | Dire Wolf `src/demod_9600.c`, `fx25_*`; gr-satellites; aprs-is.net protocol pages | GPL-2.0-or-later (header read); GPL-3.0 | yes | G3RUH scrambler and the FX.25 tags. iGate upload is a network upload, not RF transmit, so it is allowed (off by default) | gr-satellites `satyaml` sample links |
| AIS: NMEA forwarding to OpenCPN | done (UDP) | NMEA 0183 AIVDM; pyais (MIT) for the checksum | MIT | yes | UDP/TCP output of AIVDM sentences | — |
| Constellations for M17 and the other digital modes; LRPT soft symbols | engineering | — | — | — | UI and file output | — |
| NOAA HRPT, GOES HRIT, MetOp AHRPT, LRPT/APT overlay, DJI DroneID, DVB-S/S2/S2X, HbbTV, SECAM encoder | partly done: HRPT, HRIT, AHRPT, DroneID and DVB-S/S2 decoders and SECAM in the encoder; S2X and HbbTV open | SatDump (HRPT/AHRPT/HRIT); SDRangel `demoddroneid`, `demoddatv` | GPL-3.0 | yes | Dish, LNA or LNB and HackRF needed. SECAM in the encoder is for synthetic tests only; sending it on air is **excluded** (transmit) | SatDump users' baseband files (no licence, local) |
| STD-C area positions on the map (lat/lon packing) | done (rectangle extent unit unverified) | xng `xng-mode-stdc` EGC area decode (survey § stdc) | Apache-2.0 / MIT | yes | Rectangle/circle/NAVAREA → coordinates | xng `stdc_egc_14s.i16` |
| ISM: field decoding for identify-only families (decoders.rs:8) | research | rtl_433 `src/devices/` per family (survey § ism ranks); RFFHEM for families rtl_433 lacks | GPL-2.0-or-later; GPL-3.0 | yes | Field layout and check per family. In rtl_433: `alecto.c`, `auriol_*.c`, `hideki.c` (Cresta), `oregon_scientific.c` (+OWL), `lacrosse*.c`, `fineoffset*.c`, `tfa_*.c`, `somfy_rts.c`, `intertechno.c`, `elro_db286a.c`, `brennenstuhl_rcs_2044.c` | rtl_433_tests (local) |
| ISM: X2D family and other 868 MHz devices (Tybox, Calybox, Deltia…) | hardware | No open X2D decoder found in rtl_433 or RFFHEM | — | — | Needs a capture of a real X2D device | none |
| ISM: per-model BLE sensor values (BTHome, Xiaomi/ATC, Govee, RuuviTag) | done | `Bluetooth-Devices/bthome-ble`, `xiaomi-ble`, `govee-ble`; `ruuvi/ruuvi.endpoints.c` | MIT; Apache-2.0; Apache-2.0; BSD-3 | yes | Object tables per model. Encrypted MiBeacon/BTHome only with the user's own bindkey | each repo's unit-test payloads |
| ISM: NRF24/CC2500 links; ISM 2.4 GHz (MiLight, MySensors, NRF nodes, Living Colors, Ansluta) | partly done: nRF24; the rest open | gr-nordic (nRF24 ESB); `sidoh/esp8266_milight_hub` (PL1167 framing); MySensors is GPL-2.0-only | GPL-3.0; MIT; **NO** | partly | MiLight framing can be ported. Read MySensors only as a protocol description. Needs the HackRF | — |
| ISM: log file for decodes; switching protocols off in the UI | done | — | — | — | — | — |
| ISM not decoded yet: HT12E/MC145026, Chuango, DPM, Legrand CAD, Arlec, Brel, Mertik, Falmec, BFT, blinds list | research | rtl_433 `chuango.c` and the flex confs; HT12E/MC145026 pulse formats in the chip datasheets | GPL-2.0-or-later | yes | Chuango can be ported; HT12E/MC145026 are textbook PWM. The rest have no open decoder found: they need captures | rtl_433_tests (local) |
| ISM sensors: OWL, Alecto V4, Auriol V2+, TFA 30.3222.02, Imagintronix/Opus, meat thermometers, Atech, Unitec, Rubicson 48957, Rainpoint, Tellstick T/H, DIY nodes | research | rtl_433 `oregon_scientific.c`, `alecto.c`, `auriol_*.c`, `tfa_30_3221.c`, `opus_xt300.c`, `maverick_*.c`, `thermopro_*.c`, `rubicson*.c`, `rainpoint*.c` | GPL-2.0-or-later | yes | Most of the list; check each model name against the file's model table | rtl_433_tests (local) |
| ISM alarms and doorbells (KD101, FA20RF, Kerui, Visonic, Elro DB270, Byron…) | research | rtl_433 `kerui.c`, `chuango.c`, `smoke_gs558.c`, `kidde_smoke.c`, `elro_db286a.c`, `honeywell_wdb.c`, `visonic_powercode.c` | GPL-2.0-or-later | yes | Fixed-code sensor IDs and states only | rtl_433_tests (local) |
| ISM 868: X2D, Atlantic, Hörmann, Visonic, Danfoss TP4000, Vaillant, WS3900, thermostats | partly done: Vaillant, Danfoss, Visonic, Honeywell CM921, Hörmann fixed fields; X2D, Atlantic, WS3900 open | rtl_433 `vaillant_vrt340f.c`, `danfoss.c`, `visonic_powercode.c`, `honeywell_cm921.c` | GPL-2.0-or-later | yes | Port these four. **Hörmann:** fixed fields only, never the rolling part (PURPOSE.md) | rtl_433_tests (local) |
| ISM building blocks (Manchester, parity/XOR, CRC-16, units); ISM tools (trace, pulse text, force family, RSSI threshold, corpus, antenna note) | done for the trace, the pulse text, running one protocol and the weak-burst threshold; the corpus open | rtl_433 `docs/` pulse-data format as a model | GPL-2.0-or-later | yes | The regression corpus stays local (no licence) | — |
| Shared Scan engine for the rest | done | — | — | — | — | — |

### 5. JS8Call

| TODO item | Kind | Where to look | License | AGPL-OK | What it settles / what to port | Test data (licence) |
|---|---|---|---|---|---|---|
| Check against real JS8Call: WAV round trip, low SNR (spec oq 2) | research | `JS8Call-improved` `media/tests/*.wav` (survey § js8) | GPL-3.0 | yes | Black-box decode with the expected counts in the file names | 9 WAVs (GPL-3.0) |
| MULTI decode, "JS8 40", Ultra, OSD, coherent likelihood, SIC, soft combining, frequency tracker | partly done: OSD, subtraction passes, the Ultra submode | JS8Call-improved `JS8_Mode/` (`decoder_aided_redemod.h`), `tools/sic_*`; WSJT-X `lib/ft8/osd174_91.f90` (adapt to (174,87)); `jl1nie/mfsk-core` | GPL-3.0 | yes | Port MULTI first, then OSD and SIC. Also settles js8.md oq 3 (fork differences) | same WAVs |
| Clock-drift tools, DT, offset/band filters, no TX below 500 Hz | engineering | JS8Call-improved `JS8_Mainwindow` as a behaviour reference | GPL-3.0 | yes | — | — |
| Composer (typeahead, macros, Tune, reply targets, `HW CPY?`…); repeating heartbeat and CQ | engineering + excluded | JS8Call-improved | GPL-3.0 | yes | **Repeating heartbeat/CQ is excluded:** it sends without a click (PURPOSE.md, TRANSMISSION.md). The rest is UI | — |
| Call activity table, per-band DB, offset markers, UTC clock, meter, WAV save, blocklist | done except the relay-through icon and a clear-all button | AD1C `cty.dat` for DXCC (download only) | data licence: free use | n/a | — | — |
| Groups, INFO/STATUS texts, allow/block lists, @ALLCALL opt-out; HB ACK (rate, intelligent) | engineering + excluded | JS8Call-improved | GPL-3.0 | yes | **An automatic HB ACK is excluded** (it would send without a click). Keep it as a preview | — |
| Inbox management, `RETRIEVE MSG`, message counts, Latin-1 check | engineering | js8-messaging.md | — | — | — | — |
| PTT by DTR/RTS or command, CAT, split, TCI/DXLab/HRD, QSY, 60/160 m, sound cards, instances, band hopping | engineering | Hamlib `src/rig.c` (CAT); Expert Electronics TCI protocol PDF | LGPL-2.1-or-later (header read) | yes | Only within the one transmit path in TRANSMISSION.md (an explicit click on a licensed operator's rig) | — |
| ADIF + DXCC, Log QSO, notifications, watchdog, APRS-IS/JS8NET, WSJT-X UDP, N1MM/N3FJP | mostly done; APRS-IS relaying of `@APRSIS CMD` and checks against the real services open | adif.org spec; WSJT-X `Network/NetworkMessage.hpp`; N1MM UDP broadcast documentation | GPL-3.0 (WSJT-X) | yes | Wire formats | — |
| PSKReporter | done | pskreporter.info developer page (IPFIX format) | document | n/a | Upload format for spots (receive reports, no RF) | — |
| API: JSON over TCP/UDP port 2242 | done | JS8Call-improved `docs/API.md` | GPL-3.0 | yes | Every message type | — |
| JS8 60 | research | JS8Call-improved `JS8_Mode/` | GPL-3.0 | yes | Tone spacing, period and the LDPC use for the 60 s mode | test WAVs if present |

### 6. Security research (own equipment only)

| TODO item | Kind | Where to look | License | AGPL-OK | What it settles / what to port | Test data (licence) |
|---|---|---|---|---|---|---|
| TEMPEST: wide-span waterfall correlated with own screen/keyboard/CPU activity | done (`crates/sdr-app/src/ui/emissions.rs`) | Correlate a spectrum with a known on/off load pattern; no outside source needed | — | — | — | own recordings |
| TEMPEST: screen-emanation view (pixel-clock harmonic, recovered frame), HackRF | done in code (`ui/tempest.rs`, `sdr-dsp/src/tempest.rs`); real hardware check open | `git-artes/gr-tempest` (sync and resampling blocks); `martinmarinov/TempestSDR` + its thesis PDF (`documentation/acs-dissertation.pdf`); `emidan19/deep-tempest` (learned restoration) | GPL-3.0-or-later (header read); GPL-3.0; GPL-3.0 (COPYING) | yes | Line and frame rate search and the 2-D sync. Needs the HackRF's bandwidth | gr-tempest `examples/` recordings (GPL-3.0) |
| TEMPEST: keyboard-emanation demo (arXiv 2509.00043) | done in code (keyboard lab); real keyboard check open | arXiv 2509.00043, "Keystroke Detection by Exploiting Unintended RF Emission from Repaired USB Keyboards" | CC BY 4.0 (paper); no code | n/a | Band, normalisation, peak detection and template matching, written from the paper. Own keyboard only | none published |
| TEMPEST guardrails (notice, no stored captures of others, never aimed at a named person) | engineering | PURPOSE.md | — | — | — | — |
| Fixed-code / rolling-code flag (two presses compared), RSSI-trigger capture | done for the two-press flag (`ui/workbench.rs`) | Compare two presses in memory and keep only the flag. rtl_433 `secplus_v*.c` and KeeLoq-style frame fields show which bits are fixed | GPL-2.0-or-later | yes | **Storing or replaying the hopping part is excluded** (PURPOSE.md). The flag and the fixed serial are fine | none needed |

### Debt: `shortcut:` comments in channel plugins (only those that mark something unverified or a missing feature with an outside source)

| Shortcut (file:line) | Kind | Where to look | License | AGPL-OK | What it settles / what to port | Test data (licence) |
|---|---|---|---|---|---|---|
| dmr/dmr.rs:200 ISO-8859 parts read as Latin-1 | done (`sdr_dsp::text::iso8859`) | `encoding_rs` (ISO-8859-2..16 tables) or the unicode.org mapping files | (Apache-2.0 OR MIT) AND BSD-3 | yes | Exact tables. The project does not use it yet (it is not in Cargo.lock); 15 static tables would avoid the dependency | — |
| dmr/dmr.rs:492 `[U]` vendor LC address positions | done (ported from SDRTrunk) | SDRTrunk `lc/full/motorola/CapacityPlusVoiceChannelUser.java`, `CapacityPlusWideAreaVoiceChannelUser.java`, `MotorolaGroupVoiceChannelUser.java`, `lc/full/hytera/*` | GPL-3.0-or-later | yes | Field positions per FID | no public vendor IQ |
| dmr/dmr.rs:591 rate-1 data | done | see §2 "DMR confirmed data" | — | — | — | — |
| dmr/dmr.rs:607 RS(12,9) check only | engineering | SDRTrunk `edac/ReedSolomonErasureDecoder.java`; MMDVMHost `RS129.cpp` (or-later, survey) | GPL-3.0-or-later / GPL-2.0-or-later | yes | Erasure decoding if weak signals need it | — |
| dmr/dmr.rs:773 UDT appended-block CRC mask | research | ETSI TS 102 361-1 Annex B (CRC masks, free); SDRTrunk `data/header/UDTHeader.java`, `packet/UDTShortMessageService.java` | GPL-3.0-or-later | yes | The mask value | — |
| dmr/dmr.rs:1102 `[U]` XPT state 3 + address 0 | research | SDRTrunk `lc/shorty/HyteraXPTChannel.java`, `csbk/hytera/HyteraXPTSiteState.java`; dsd-neo `examples/hytera_xpt_chan.csv` | GPL-3.0-or-later | yes | XPT state and address semantics | no public XPT IQ |
| dmr/dpmr.rs:169 no encryption flag, no SLD text | research | dsd-neo `src/protocol/dpmr/dpmr_data.c`, `dpmr_header.c`; SDRTrunk `module/decode/dpmr/message/*`; ETSI TS 102 658 (free) | GPL-3.0-or-later | yes | SLD text assembly and any header flag for scrambling. Flag only, never descramble | dsd-neo `dpmr.iq` (GPL-3.0) |
| dmr/dpmr.rs:291 version bits after the mode | research | ETSI TS 102 658 header field map; SDRTrunk `dpmr/message/CommunicationMode.java` | GPL-3.0-or-later | yes | The real bit position | dsd-neo `dpmr.iq` |
| dmr/dstar.rs:263 / :265 late entry from slow data; last partial superframe | engineering | MMDVMHost `DStarSlowData.cpp` (or-later, survey); JARL D-STAR spec (English, public) | GPL-2.0-or-later | yes | Header rebuilt from the slow-data mini-headers | dsd-neo `dstar.iq` |
| dmr/fec.rs:527 rate-¾ trellis table from memory | done (test `trellis34_matches_sdrtrunk`) | SDRTrunk `edac/trellis/DMR_3_4_Node.java`, `ViterbiDecoder_3_4_DMR.java`, test `DataBlock3_4RateTrellisTest.java`; ETSI TS 102 361-1 (free). Not MMDVMHost `DMRTrellis.cpp` (GPL-2.0-only) | GPL-3.0-or-later | yes | Compare the transition and constellation tables | SDRTrunk test vectors |
| dmr/lib.rs:911 call identity per block | engineering | — | — | — | — | — |
| dmr/lrrp.rs:86 `[U]` LRRP token layouts | done (ported from SDRTrunk) | SDRTrunk `ip/mototrbo/lrrp/token/*.java` (31 tokens); dsd-neo `tests/protocol/dmr/test_dmr_lrrp_coordinate_formulas.c` | GPL-3.0-or-later | yes | Every token ID, its length and the coordinate scaling | dsd-neo unit tests |
| dmr/m17.rs:385 lost frames not filled | done (lost frames play as silence) | M17 spec (FN counter) | — | — | Fill FN gaps with silence | dsd-neo `m17_lsf_weak.iq` |
| dmr/nxdn.rs:403 UDCH/FACCH2 not decoded | research | MMDVMHost `NXDNUDCH.cpp` (or-later, survey); SDRTrunk `nxdn/layer3/call/DataCall*.java` | GPL-2.0-or-later / GPL-3.0-or-later | yes | Data-frame coding and payload | dsd-neo `nxdn96.iq` |
| dmr/nxdn.rs:546 channel mode before SITE_INFO | engineering | SDRTrunk `nxdn/NXDNChannelInfoPreloadData.java` (preload idea) | GPL-3.0-or-later | yes | — | — |
| dmr/nxdn.rs:655, :713, :788 (move timing, counter, INFO3) | engineering | NXDN TS 1-A/1-B (public from the NXDN Forum) | — | — | — | — |
| dmr/p25.rs:6 Hamming/Golay/trellis from memory | done (test `tables_match_sdrtrunk`) | SDRTrunk `edac/Hamming10.java`, `Golay24.java`, `trellis/P25_1_2_Node.java`, `P25_3_4_Node.java`; MMDVMHost `P25Utils.cpp`, `P25Data.cpp` (or-later). Not `P25Trellis.cpp` (GPL-2.0-only) | GPL-3.0-or-later / GPL-2.0-or-later | yes | Table-by-table comparison | GopherTrunk `mmr-*-cc.cfile` (Apache-2.0, real) |
| dmr/p25.rs:559, :582 (voice before the call is named, 4V numbering) | engineering | OP25 `p25p2_tdma.cc` | GPL-3.0-or-later | yes | — | dsd-neo `p25p2_cc.iq` |
| dmr/p25.rs:899 MFID ≠ 0 TSBKs skipped | partly done: Motorola and L3Harris TSBKs named, their fields not read | SDRTrunk `p25/phase1/message/tsbk/motorola/*` (22), `tsbk/harris/*` (6); OP25 `tk_p25.py` | GPL-3.0-or-later | yes | Motorola/Harris grants and patches | GopherTrunk real P25 CC |
| dmr/p25p2.rs:207 punctured parity zero-filled | engineering | SDRTrunk `edac/ReedSolomon_63_P25.java`, `ReedSolomonErasureDecoder.java` | GPL-3.0-or-later | yes | Erasure decoding | dsd-neo `p25p2_cc.iq` |
| dmr/synth.rs:389, trunk_dmr.rs:110 `[U]` Cap+ layout and site status | done (vendor fields ported from SDRTrunk) | SDRTrunk `csbk/motorola/CapacityPlusSiteStatus.java`, `CapacityPlusNeighbors.java`, `lc/shorty/CapacityPlusRestChannel.java` | GPL-3.0-or-later | yes | Rest channel, LSN bitmap and site fields | no public Cap+ IQ |
| dmr/trunk_dmr.rs:112 `[U]` Con+ grant/terminate | done except one private-call octet taken from one capture | SDRTrunk `ConnectPlusVoiceChannelUser.java`, `ConnectPlusTerminateChannelGrant.java`, `lc/shorty/ConnectPlusControlChannel.java`; dsd-neo `examples/connect_plus_chan.csv` | GPL-3.0-or-later | yes | Grant and terminate layout | none |
| dmr/trunk_dmr.rs:137 `[U]` XPT site status | research | SDRTrunk `HyteraXPTSiteState.java`, `HyteraXPTAdjacentSites.java` | GPL-3.0-or-later | yes | — | none |
| dmr/trunk_dmr.rs:179 `[U]` LSN 9–16 bitmap always present | done | SDRTrunk `CapacityPlusSiteStatus.java` (fragment handling) | GPL-3.0-or-later | yes | When the second bitmap is present | none |
| dmr/trunk_dmr.rs:233 `[U]` vendor Short LC fields | done (ported from SDRTrunk) | SDRTrunk `lc/shorty/*` (Cap+, Con+, XPT) | GPL-3.0-or-later | yes | — | none |
| dmr/ysf.rs:6 DT/Data FR not decoded | done for GPS; Data FR still open | see §2 "YSF data and GPS" | — | — | — | — |
| tetra/acelp.rs:8, :108 simplified tables, bit allocation | research | GopherTrunk TETRA ACELP (clean-room, said to be bit-exact); ETSI EN 300 395-2 (free). Avoid copying the JMBE/mbelib-neo ACELP tables (ETSI rights, survey) | Apache-2.0 | yes | Real quantiser tables and the post-filter | telive `testfile.acelp` (GPL-3.0); dsd-neo `hello_tetra.codec` |
| tetra/burst.rs:7, lib.rs:229 no RRC matched filter | done (RRC matched filter in `burst.rs`) | osmo-tetra `src/demod/` (π/4-DQPSK receiver); dsd-neo TETRA CQPSK demod | AGPL-3.0; GPL-3.0-or-later | yes | — | dsd-neo `tetra_*_real_air_*.iq` (Apache-2.0) |
| tetra/burst.rs:29 dibit → phase mapping | done (ported from osmo-tetra) | osmo-tetra `src/phy/tetra_burst.c`, `tetra_burst_sync.c` | AGPL-3.0 | yes | Mapping and training sequences | same real-air IQ |
| tetra/coding.rs:17 CRC init/feed order | done (ported from osmo-tetra) | osmo-tetra `src/lower_mac/crc_simple.c` (+ `src/crc_test.c`) | AGPL-3.0 | yes | Exact CRC-16 | `crc_test.c` vectors |
| tetra/coding.rs:28 K=5 generators | done (ported from osmo-tetra) | osmo-tetra `src/lower_mac/tetra_conv_enc.c`, `viterbi*.c` | AGPL-3.0 | yes | The real mother code | `conv_enc_test.c` |
| tetra/coding.rs:61 puncturing | done (ported from osmo-tetra) | osmo-tetra `tetra_conv_enc.c` (puncturer tables) | AGPL-3.0 | yes | Per-rate index lists | — |
| tetra/coding.rs:149 interleaver | done (ported from osmo-tetra) | osmo-tetra `src/lower_mac/tetra_interleave.c` | AGPL-3.0 | yes | Block interleaver i = f(k) | — |
| tetra/coding.rs:188 scrambler seed | done (ported from osmo-tetra) | osmo-tetra `src/lower_mac/tetra_scramb.c` | AGPL-3.0 | yes | Colour-code LFSR seed and taps | — |
| tetra/lib.rs:66 no address type | research | osmo-tetra `src/tetra_mac_pdu.c` (address types); SDRTrunk `tetra/` MAC | AGPL-3.0 | yes | SSI/GSSI/USSI split | — |
| tetra/pdu.rs:283 LIP widths and scaling `[verify]` | done (ported from dsd-neo) | SDRTrunk `tetra/message/sds/lip/LipShortLocationReport.java`, `LipLongLocationReport.java`, test `LipTest.java`; osmo-tetra-sq5bpf (survey); ETSI TS 100 392-18-1 (free) | GPL-3.0-or-later; AGPL-3.0 | yes | Field widths and lat/lon scaling | `LipTest.java` vectors |
| gnss/code.rs:76 PRN table transcribed | research | IS-GPS-200 (gps.gov, public); PocketSDR `src/sdr_code.c` | BSD-2 | yes | All 32 G2 delays cross-checked | PocketSDR samples |
| gnss/glonass.rs:6 Hamming map and string fields | research | GLONASS ICD L1/L2 (public); RTKLIB `src/rcvraw.c` `decode_glostr` | BSD-2 | yes | Field positions and the Hamming check | PocketSDR `sample/` L1 files (BSD-2); check that they cover the GLONASS L1OF band |
| gnss/glonass.rs:32 7 of 14 channels at 4 MS/s | engineering | Mini SDR runs 8 MS/s (hardware on hand) | — | — | — | — |
| gnss/lib.rs:10, nav.rs:4 ephemeris scale factors and subframe layout | research | IS-GPS-200; RTKLIB `rcvraw.c` `decode_subfrm1..3` | BSD-2 | yes | Oracle on the same subframes | CTTC capture (local) |
| gnss/nav.rs:162 week era | engineering | — | — | — | Already handled by the clock rule | — |
| sonde/dfm.rs:152 serial channel heuristic | done | `rs1729/RS` `demod/mod/dfm09mod.c`; radiosonde_auto_rx `autorx/` DFM ID handling | GPL-3.0 | yes | How the serial is assembled and aged | xng `sonde_96k.cf32` (RS41 only) |
| sonde/dfm.rs:220 ellipsoid vs MSL height | research | `rs1729/RS` `dfm09mod.c` (height output per mode) | GPL-3.0 | yes | sonde.md oq 6 | — |
| sonde/imet4.rs:210, :217, :229 ID ageing, frequency in hash, altitude datum | research | radiosonde_auto_rx iMet ID scheme (as SondeHub uses it); `rs1729/RS` `imet/imet1rs_dft.c` | GPL-3.0 | yes | IDs that match SondeHub's, and the datum | — |
| sonde/m10.rs:8 one slicer for 9616/9600 | done | `rs1729/RS` `demod/mod/m10mod.c`, `mXXmod.c` (M20) | GPL-3.0 | yes | Rates and the M20 frame | auto_rx samples (no licence, local) |
| sonde/rs92.rs:89 bytes 0A–0B undocumented | done | `rs1729/RS` `rs92/rs92mod.c` | GPL-3.0 | yes | — | — |
| drm/modes.rs:122, :9, :75, frame.rs:4 stand-in cell tables | done (ported from SDRangel `modemdrm`) | survey § drm (SDRangel `modemdrm` `drmcellmap.cpp`, `drmfac`, `drmsdc`) | GPL-3.0-or-later | yes | Already mapped | Dream SourceForge recordings (local) |
| drm/lib.rs:18, :203 xHE-AAC | done (libxaac) | see §2 "DRM xHE-AAC" | — | — | — | — |
| drm/ofdm.rs:6 flat-channel estimate | partly done: linear interpolation of the gain references in time and frequency (`ofdm.rs:13`) | Dream `src/chanest/ChannelEstimation.cpp` (2-D Wiener) | GPL-2.0-or-later (survey) | yes | Wiener interpolation over the pilot lattice | Dream test cases (local) |
| ism/decoders.rs:8 identify-only families | research | see §2 ISM rows | — | — | — | — |
| ism/tpms.rs:13 per-frame counters dropped | engineering | — | — | — | — | — |
| ism/tpms.rs:293 truck temperature sign | research | rtl_433 `tpms_truck.c` | GPL-2.0-or-later | yes | Signed or unsigned (tpms.md oq 7) | rtl_433_tests `tpms_truck` if present (local) |
| ism/tpms.rs:548 Steelmate row length | engineering | — | — | — | — | — |
| ism/tpms.rs:593 TyreGuard 400 kPa vs PSI | research | rtl_433 `tpms_tyreguard400.c` (output key and unit) | GPL-2.0-or-later | yes | The unit | rtl_433_tests (local) |
| ism/tpms.rs:606 SmarTire sync | engineering | rtl_433 `tpms_smartire.c` | GPL-2.0-or-later | yes | — | — |
| acars/lib.rs:6 no positions from message text | partly done: ADS-C basic reports; positions in other message text open | libacars, xng label parsers, `acars-decoder-typescript` (survey § acars) | MIT | yes | Already mapped | — |
| acars/lib.rs:128 XID/ATN skipped | research | dumpvdl2 `xid.c`, `x25.c` (survey) | GPL-3.0 | yes | Already mapped | xng `vdl2_opflasher_105k.cs16` (no licence) |
| acars/lib.rs:130 ACARS inside AVLC | engineering | dumpvdl2 `acars.c` | GPL-3.0 | yes | — | same |
| acars/message.rs:63 CRC bit order and init | shortcut removed: CRC-16 lsb first, init 0 (no ACARS golden test yet) | xng `xng-mode-acars` CRC; libacars. Not acarsdec (LGPL-2.0-only) | Apache-2.0/MIT; MIT | yes | Bit order and init value | xng `acars_100k.cs16` (no licence, local) |
| acars/vdl2.rs scrambler taps (settled: X^15+X+1, checked on xng's off-air VDL2 recording) | research | dumpvdl2 `decode.c` (descrambler); xng `xng-mode-vdl2` | GPL-3.0; Apache/MIT | yes | Taps and seed | xng VDL2 recording |
| acars/vdl2.rs:332 differential detection, no Gardner | engineering | dumpvdl2 `demod.c` | GPL-3.0 | yes | Carrier PLL and timing loop | same |
| packets/wmbus/app.rs:342 0x8F receiver address | research | wmbusmeters `src/wmbus.cc` (ELL parsing); OMS Specification Vol. 2 (free from OMS-Group) | GPL-3.0-or-later (header read) | yes | The 0x8F layout | wmbusmeters `simulations/` telegrams (GPL-3.0) |
| packets/wmbus/app.rs:368 PayloadCRC when ENC=0 | research | same | same | yes | Whether the CRC is there | same |
| packets/zigbee.rs:125 slicer not frozen | engineering | — | — | — | — | — |
| packets/zigbee.rs:196 802.15.4-2015 addressing and IEs | done (frame version 2 PAN ID rules and IEs) | Wireshark `epan/dissectors/packet-ieee802154.c`; IEEE 802.15.4 (free via IEEE GET) | GPL-2.0-or-later | yes | PAN-ID compression table for frame version 2 and the IE parsing | Wireshark sample captures wiki (various) |
| packets/zwave.rs:265 routing header inferred; R3 routed frames | research | Z-Wave Alliance public specification (G.9959 MAC + routing); `z-wave-zniffer-specs` | BSD-3 (zniffer) | yes | Routing header extension | own recordings |
| dvbt/fec.rs:150 scalar Viterbi | engineering | — | — | — | — | — |
| dvbt/rx.rs:82 no hierarchical streams | research | survey § dvbt (SDRangel) | GPL-3.0-or-later | yes | Low value in the Nordics | — |
| dvbt/rx.rs:127 DC tracker | engineering | — | — | — | — | — |
| dvbt/ts.rs:136 ISO 6937 / ISO 8859 parts | done (EN 300 468 annex A tables) | ETSI EN 300 468 Annex A (free); `encoding_rs` for ISO-8859-x | (Apache-2.0 OR MIT) AND BSD-3 | yes | Character tables. Also fixes the RDS accents debt (redsea, survey § rds) | — |
| atv/lib.rs:688 first-order loop | engineering | — | — | — | — | — |
| atv/lib.rs:839 one pole/zero, not Rec. 405 | research | ITU-R BT.470 / CCIR Rec. 405 pre-emphasis network (free ITU download) | document | n/a | Exact network | PALindrome captures (MIT, survey) |
| atv/synth.rs:202 no SECAM, no band-limiting "before real TX" | engineering + excluded | ITU-R BT.470 | document | n/a | Filters for the synthetic test source. **Real TX is excluded** (TRANSMISSION.md) | — |
| atv/synth.rs:306 0.75 MHz vestige only | engineering | ITU-R BT.470 (I and L: 1.25 MHz) | document | n/a | — | — |
| cellscan/gsm.rs:210 Fire code detects only | research | libosmocore `src/coding/gsm0503_coding.c` (xCCH Fire code); 3GPP TS 45.003 (free) | GPL-2.0-or-later (survey) | yes | Burst-error trapping | libosmocore coding tests |
| cellscan/gsm.rs:253 no MLSE | research | survey § gsm (gr-gsm `viterbi_detector.cc`) | GPL-3.0-or-later | yes | Already mapped | gr-gsm `test_data` (BCCH only, local) |
| cellscan/lte.rs:88 200 Hz ambiguity at low SNR | research | survey § cellscan (LTE-Cell-Scanner, srsRAN PBCH/MIB) | AGPL-3.0 | yes | A passing MIB CRC removes the ambiguity | srsRAN `signal.1.92M.dat` (AGPL) |

Not listed: `dmr/p25.rs:64` and `p25.rs:332`. They are deliberate design choices and need no outside source.

### 9. Open questions

| TODO item | Kind | Where to look | License | AGPL-OK | What it settles | Test data |
|---|---|---|---|---|---|---|
| Danish DAB blocks | research + engineering | Slots- og Kulturstyrelsen (slks.dk), DAB block tender documents (they list the Band III blocks per DAB layer); ITU GE06 plan (BR IFIC GE06 special section). Simplest: run our own 5A–13F block scan with a Band III antenna | public documents | n/a | The blocks in use per region. The register gives the licence; the scan shows what is on air | own scan |
| NAVTEX stations for Danish waters | research | ITU MARS NAVTEX list (itu.int `ITU-R/terrestrial/mars/Documents/Navtex.pdf`); IMO GMDSS Master Plan circular (GMDSS.1/Circ.); Søfartsstyrelsen "Navigation through Danish Waters" | public | n/a | The search found Swedish stations covering the Baltic, the Sound, the Belts, Kattegat and Skagerrak: Gislövshammar (J), Grimeton (I) and Bjuröklubb (H). No Danish station was found. Check Norway (Skagerrak) in the ITU list | — |
| Danish DMR repeater frequencies | research | RadioID repeater list (already a download in the app, download only); RepeaterBook Denmark (`repeaterbook.com/row_repeaters/…state_id=DK`, terms forbid bundling); EDR (edr.dk) | third-party data | download only | Most Danish DMR repeaters sit around 434.6–434.9 MHz with a −2 MHz shift (RepeaterBook). Never bundle the list | — |
| Danish pager networks | research | Digitaliseringsstyrelsen frekvensplan (digst.dk; the frequency authority moved there from SDFI); Swissphone's Sønderborg case study (a POCSAG fire-service network exists); DAPNET transmitter map (amateur POCSAG) | public | n/a | Bands from the plan. The Sønderborg study confirms that a POCSAG fire-service network exists but gives no frequencies. Confirm by scanning with our own RTL-SDR | own scan |
| Is 2G GSM still on air in Denmark | research | **Mastedatabasen.dk** (official, by Digitaliseringsstyrelsen): filter Technologies = 2G per operator; TDC Net's announced 2G switch-off | public | n/a | Per-site 2G status. Our own GSM band scan confirms it | own scan |
| Meshtastic / Z-Wave activity in Denmark | research + engineering | Public Meshtastic node maps (MQTT-fed); Z-Wave has no public register. Run our own Z-Wave/LoRa decoders at home | third-party data | download only | — | own scan |
| Repeater list country from location, offline | research | Natural Earth admin-0 countries, 1:110m (public domain) | public domain | yes | Point-in-polygon on a bundled ~100 kB file. Bundling is allowed: public domain is not a third-party register | — |
| Artemis on macOS: permanent `~/Artemis` or temp folder | engineering | — | — | — | Product decision | — |
| Export to DSD+ file formats | engineering | Our own import code (the format is undocumented; DSD+ is closed freeware) | — | — | Reverse the import mapping | — |
| JS8Call replies: click-to-send or automatic | excluded (automatic) | PURPOSE.md, TRANSMISSION.md ("nothing is ever sent automatically") | — | — | Keep them click-to-send | — |
| Zigbee: decrypt with the user's own network key | research + excluded | Wireshark `packet-zbee-security.c` (AES-CCM* nonce, key handling); the Zigbee spec (CSA, public download) | GPL-2.0-or-later (SPDX read) | yes | Allowed with a key the user typed for their own network. **The default trust-centre key ("ZigBeeAlliance09") is excluded** (PURPOSE.md, publicly known key) | own network |
| Run-time third-party plugins (WASM component host) | engineering | `bytecodealliance/wasmtime` | Apache-2.0 | yes | Not in v1 by design | — |

### Top 15: where an open-source source helps most

| # | Item | Source | Effort |
|---|---|---|---|
| 1 | **Done:** TETRA: replace every `[verify]` table (coding.rs, burst.rs, lib.rs:66) | osmo-tetra (AGPL-3.0, same licence) + dsd-neo real-air IQ | M |
| 2 | **Mostly done** (one XPT `[U]` left): DMR `[U]` vendor layouts: Cap+, Con+, XPT, vendor LC, Short LC (8 shortcuts) | SDRTrunk `dmr/message/data/{csbk,lc}/{motorola,hytera}` | M |
| 3 | **Done:** LRRP token layouts (lrrp.rs:86) | SDRTrunk `lrrp/token/*` + dsd-neo LRRP tests | S |
| 4 | **Done** (MFID TSBKs named only): P25 FEC tables from memory (p25.rs:6) + MFID TSBKs (p25.rs:899) | SDRTrunk `edac/*`, `tsbk/motorola|harris`; GopherTrunk real P25 CC | S |
| 5 | **Done:** DMR rate-¾ trellis check (fec.rs:527) + rate-1/confirmed data | SDRTrunk trellis + `DataBlock1Rate`, `ConfirmedDataBlock` with tests | S |
| 6 | GNSS nav fields, scale factors, GLONASS strings, PRN table | RTKLIB `rcvraw.c`, PocketSDR `sdr_code.c` + samples (BSD-2) | M |
| 7 | **Partly done** (OSD): JS8: real-WAV test, then MULTI/OSD/SIC, API, JS8 60 | JS8Call-improved (GPL-3.0) | S (test) / L (decoder) |
| 8 | **Partly done** (LIP): TETRA LIP widths (pdu.rs:283) and ACELP tables | SDRTrunk `LipTest.java`; GopherTrunk ACELP + telive vectors | M |
| 9 | **Partly done** (VDL2 scrambler settled on a golden test): ACARS CRC (message.rs:63) and VDL2 scrambler (vdl2.rs:27) | xng recordings + dumpvdl2 | S |
| 10 | **Partly done** (YSF GPS): YSF GPS/data and NXDN UDCH | YSFGateway `GPS.cpp`, MMDVMHost `NXDNUDCH.cpp` (both or-later) | S |
| 11 | dPMR SLD text and version bits | dsd-neo `dpmr_data.c`, SDRTrunk dPMR, ETSI TS 102 658 | S |
| 12 | wM-Bus ELL 0x8F and PayloadCRC | wmbusmeters `wmbus.cc` + OMS Vol. 2 | S |
| 13 | **Partly done** (DFM serial, M10/M20 rates, RS92 bytes): Sonde shortcuts (DFM serial and height, M10/M20 rate, iMet ID, RS92 bytes) | rs1729/RS, radiosonde_auto_rx (GPL-3.0) | S |
| 14 | **Done** (slideshow decodes on air): DAB MOT `[unverified]` fields and packet-mode slideshow | EN 301 234 / TS 101 499 PDFs in DAB-Radio; SDRangel `modemdr` | M |
| 15 | **Done in code** (real hardware check open): TEMPEST screen view | gr-tempest (GPL-3.0-or-later headers), TempestSDR thesis | L |

Close next, at no cost: Remote ID 0x0D is already settled by opendroneid-core-c (S). 2G in Denmark can be read from Mastedatabasen.dk (S). GSM Fire-code correction comes from libosmocore (S).

## TODO.md items: app, devices and remote, release, quality

Scope: TODO.md sections 3, 4, 7, 8 (with the CPU audit and the debt items users notice most) and the driver items in "Needs hardware we don't have". Decoders themselves are in the decoder sections above and are not repeated here.

Kind: **research** = an open-source project or public protocol document answers it; **engineering** = plain Rust/egui work; **hardware** = needs a device we lack; **excluded** = transmit (research-only per TRANSMISSION.md) or a closed protocol with no public description.

Licences were checked with `gh api repos/<o>/<r>/license`; where that said GPL-2.0, NOASSERTION or nothing, the LICENSE/COPYING file or a source header was read. Short names used below:

| Name | Repository | Licence (checked) |
|---|---|---|
| SDR++ | AlexandreRouma/SDRPlusPlus | GPL-3.0 (repo LICENSE; band plans in `root/res/bandplans/*.json` carry only author fields, so GPL-3.0) |
| gqrx | gqrx-sdr/gqrx | GPL-3.0 (headers: "version 3, or any later") |
| SDRangel | f4exb/sdrangel | GPL-3.0 (headers: "version 3 or later"); its `wdsp/` is GPL-2.0-or-later (header in `wdsp/emnr.cpp`) |
| OWRX+ | luarvique/openwebrx | AGPL-3.0 |
| liquid | jgaeddert/liquid-dsp | MIT |
| redsea | windytan/redsea | MIT |
| PocketSDR | tomojitakasu/PocketSDR | NOASSERTION → LICENSE.txt is BSD-2-Clause |

Licences that block reuse: none of the sources below is GPL-2.0-only. The SpyServer protocol header (`spyserver_protocol.h` in SDR++) carries only "Copyright Youssef Touil" with no grant; do not copy it, use SDRangel's GPL-3.0 `spyserver.h` instead. The Hermes-Lite2 repository has no licence: read its protocol wiki as a description only. Third-party data (band plans, EiBi, aircraft/airport lists, repeater lists, web-SDR lists) stays download-on-request per the data rule.

### Needs hardware we don't have (driver items)

| TODO item | Kind | Where to look | License | AGPL-OK | What to take |
|---|---|---|---|---|---|
| HackRF One: first real run of the driver | hardware: HackRF One | greatscottgadgets/hackrf `host/libhackrf/src/hackrf.c` | BSD-3 (file header; repo says GPL-2.0 for firmware/tools) | yes | Cross-check vendor requests, sample-rate/baseband-filter setting order, transfer sizes |
| HackRF: FPV video on a real transmitter | hardware: HackRF + an analogue FPV transmitter | — | — | n/a | Decoder exists; needs an on-air test |
| HackRF: throughput at 14–20 MS/s in release | hardware: HackRF | libhackrf `hackrf.c` (transfer count/size) | BSD-3 | yes | Number/size of in-flight USB transfers |
| HackRF: DECT 1880–1900 MHz | hardware: HackRF | (decoder side in open-source survey) | — | n/a | On-air test only |
| HackRF: 2.4 GHz protocols | hardware: HackRF | (decoder side in open-source survey) | — | n/a | On-air test only |
| Remote ID over Bluetooth coded PHY | hardware: HackRF or BLE 5 dongle | JiaoXianjun/BTLE (coded PHY not covered; Bluetooth Core spec Vol 6 Part B is public) | Apache-2.0 | yes | Coded PHY FEC (K=4 conv. code, pattern mapper) from the Core spec |
| DJI DroneID (opt-in) | hardware: HackRF + DJI drone | proto17/dji_droneid | MIT | yes | ZC sync, descrambler, turbo-decode chain |
| DVB-S/S2 DATV on QO-100 | hardware: HackRF, LNB, 13–18 V bias-T | pabr/leansdr | GPL-3.0 | yes | Receiver done (plugins/channels/datv); an on-air check remains |
| KrakenSDR / clock-shared RTL-SDRs: Bartlett, MUSIC, bearings on map | hardware: KrakenSDR | krakenrf/krakensdr_doa `_sdr/_signal_processing/`; petotamas/pyargus `pyArgus/directionEstimation.py` | GPL-3.0; GPL-3.0 | yes | Bartlett/Capon/MUSIC scanning, ULA/UCA steering vectors, forward-backward averaging |
| Kraken: real coherence; noise-source switching tuner | hardware: KrakenSDR | krakenrf/heimdall_daq_fw (`Firmware/_daq_core/`) | GPL-3.0 | yes | Noise-source calibration, IQ/delay/phase correction loop |
| Kraken: passive radar against ADS-B | hardware: KrakenSDR | krakensdr_pr (same org; not checked) | — | — | Our ADS-B already gives truth |
| Kraken: sync accuracy, resync interval, USB hub limits, resync after overflow | hardware: KrakenSDR | heimdall_daq_fw `_daq_core/delay_sync.py` | GPL-3.0 | yes | Resync trigger thresholds |
| Interferometer, beam steering, MIMO device sets | hardware: KrakenSDR | SDRangel `plugins/channelmimo/` (interferometer, beamsteeringcwmod) | GPL-3.0 | yes | Cross-correlation/phase display |
| Pseudo-Doppler DF with a switched antenna board | hardware: switch board | textbook (Doppler DF: phase-derivative vs switch clock) | — | n/a | — |
| Tool to write dongle serials to the EEPROM | research (works on our RTL-SDRs) | osmocom/rtl-sdr `src/rtl_eeprom.c` | GPL-2.0-or-later (header) | yes | EEPROM layout, string descriptors, checksum-free write over I2C |
| Wi-Fi sensor on the Pi node (monitor mode) | hardware: monitor-mode Wi-Fi dongle on Linux | — | — | n/a | Adapter exists; test on device |
| BLE 5 dongle for Coded PHY Remote ID | hardware: BLE 5 coded-PHY dongle | bluez/bluer (scan with PHY flags) | BSD-2 (LICENSE) | yes | LE extended scan with coded PHY |
| GOES HRIT / GK-2A LRIT ~1694 MHz | hardware: dish + LNA | pietern/goestools; sam210723/xrit-rx (archived) | BSD-2; MIT | yes | (decoder detail in survey) |
| MetOp AHRPT ~1701 MHz; NOAA HRPT | hardware: dish + LNA | SatDump/SatDump | GPL-3.0 | yes | (decoder detail in survey) |

### 3. App

| TODO item | Kind | Where to look | License | AGPL-OK | What to take |
|---|---|---|---|---|---|
| Sweep/Monitor: "Hide as known" | done | — | — | n/a | — |
| Sweep/Monitor: pinning | done | — | — | n/a | — |
| Sweep/Monitor filter: min dB | done | — | — | n/a | — |
| Sweep/Monitor filter: continuous/bursty | done | — | — | n/a | Duty-cycle from existing activity data |
| Sweep/Monitor filter: only new | done | — | — | n/a | — |
| TEMPEST "Try them all" queue with retune settle | done | — | — | n/a | — |
| Monitor Rings: "rising" for logged signals | done | — | — | n/a | — |
| Monitor settings saved between runs | engineering | — | — | n/a | — |
| Trunked voice channel error banner on source switch | engineering | `crates/sdr-app/src/app.rs` | — | n/a | — |
| Lent radio keeps only newest SetDeviceSettings | engineering | `engine.rs` shortcut | — | n/a | Merge keys instead of replace |
| Trunk following only for front tab | engineering | — | — | n/a | — |
| Conversation hunter: wide sweep logging bursts | done | SDR++ `misc_modules/scanner/src/main.cpp`; SDRangel `plugins/channelrx/freqscanner/` | GPL-3.0 | yes | Level threshold vs noise floor, hop/settle timing |
| Conversation hunter: second receiver jumps and stays while squelch open | done with one radio (it pauses the sweep); a second radio that listens while the first sweeps is open | SDRangel `freqscanner` (tune a channel, hold while active) | GPL-3.0 | yes | Hold/resume state machine |
| Conversation hunter: ignore constant carriers | done | — | — | n/a | Duty-cycle test over N sweeps |
| Conversation hunter: activity list, lockouts | done | SDRangel `freqscanner` frequency table with enable/ignore | GPL-3.0 | yes | Lockout list semantics |
| Activity: "busier than usual" trends | done | — | — | n/a | Per-hour-of-week baseline, z-score |
| Activity: week grid | done | — | — | n/a | — |
| Activity: 1 s rows on disk, tiered retention | done | — | — | n/a | RRD-style roll-ups (1 s 7 d, 1 min 90 d, 1 h) |
| Activity: gap before a transmission ends | done | — | — | n/a | Hang time |
| Activity: busiest list | done | — | — | n/a | — |
| Activity: webhook notifications | done | — | — | n/a | — |
| Activity: desktop notifications | done | hoodie/notify-rust | Apache-2.0/MIT | yes | Crate |
| Activity: IQ/audio snippets of new activity, click-to-listen | done | — | — | n/a | Reuse recorder ring buffer |
| Activity: zoomable 1 s timeline | done | — | — | n/a | — |
| Activity: Parquet export | research | apache/arrow-rs (`parquet` crate) | Apache-2.0 | yes | Crate |
| Activity: second radio sweeping while first listens | engineering | — | — | n/a | — |
| Channels: frequency ranges in activity monitor and scanner | done | — | — | n/a | — |
| Passive radar: GMSK demod-and-remodulate GSM reference | research | 3GPP TS 45.004 (GMSK BT 0.3), TS 45.002 (training sequences) | public spec | yes | Gaussian filter, phase accumulation, TSC for re-modulation |
| Signal ID: resume a stopped download | done | — | — | n/a | HTTP Range |
| Space weather: MUF / E-skip | research (data terms unverified) | GIRO DIDBase / prop.kc2g.com maps; SWPC JSON undocumented | unverified | check | Download-on-request only if terms allow |
| Licence registers: US import ~1 GB in memory | engineering | — | — | n/a | External sort or streaming insert |
| Licence registers: hover on selected receiver | engineering | — | — | n/a | — |
| Spectrum: min hold | done | gqrx `src/qtgui/plotter.cpp` (`m_MinHoldActive`) | GPL-3.0 | yes | Min-hold buffer reset rules |
| Spectrum: FFT window choice | done | SDRangel `sdrbase/dsp/fftwindow.cpp` | GPL-3.0 | yes | Window formulas, coherent gain/ENBW per window (Harris) |
| Spectrum: overlap | done | SDRangel `sdrbase/dsp/spectrumvis.cpp` (`m_fftOverlap`) | GPL-3.0 | yes | Overlap buffer handling |
| Spectrum: averaging modes | done | SDRangel `spectrumvis.cpp` (AveragingMode none/moving/fixed/max); gqrx `PLOT_MODE_AVG/MAX` | GPL-3.0 | yes | Moving vs fixed vs max averaging in dB vs linear |
| Spectrum: colour maps | done | SDR++ `root/res/colormaps/*.json`; viridis family (CC0, matplotlib `_cm_listed.py` data); Google Turbo | GPL-3.0; CC0; Apache-2.0 | yes | 256-entry LUTs |
| Spectrum: FPS cap | engineering | SDRangel `m_fpsPeriodMs` | — | n/a | — |
| Spectrum: peak-hold speed | done | SDRangel `glspectrumview.cpp` (`m_decay`, `m_decayDivisor`) | GPL-3.0 | yes | Decay per frame |
| Spectrum: Fill/Histogram modes and trace styles | done | gqrx `PLOT_MODE_FILLED/HISTOGRAM`; SDRangel `SpectrumStyle` | GPL-3.0 | yes | Fill gradient, histogram bins |
| Spectrum: dBm/dBV scale | done | gqrx `PLOT_SCALE_DBFS/DBMW/DBV` | GPL-3.0 | yes | Conversion with calibration offset and 50 Ω |
| Spectrum: linear scale | done | SDRangel `m_linear` | — | n/a | — |
| Spectrum: separate plot and waterfall dB ranges | done | gqrx `plotter.cpp`; SDR++ `core/src/gui/widgets/waterfall.cpp` (`setWaterfallMin/Max`) | GPL-3.0 | yes | — |
| Spectrum: zoom on power and time axes | done | gqrx `plotter.cpp` (drag on dB axis) | GPL-3.0 | yes | — |
| Spectrum: zoom buttons | engineering | — | — | n/a | — |
| Spectrum: grid intensity | done | SDRangel `m_displayGridIntensity` | — | n/a | — |
| Spectrum: band-plan overlay (22 plans) | research | SDR++ `root/res/bandplans/*.json`, drawing in `waterfall.cpp` | GPL-3.0 | yes | JSON schema (name/start/end/type); fetch on request |
| Spectrum: saved channels with tags and colours | done | gqrx `src/qtgui/bookmarkstaglist.cpp` + `plotter.cpp`; SDR++ `misc_modules/frequency_manager/src/main.cpp` | GPL-3.0 | yes | Label stacking so tags don't overlap |
| Spectrum: peak markers | done | SDRangel `sdrbase/dsp/spectrummarkers.h`; gqrx peak detection | GPL-3.0 | yes | Marker types (histogram/waterfall/annotation) |
| Spectrum: channel power | done | SDRangel `sdrgui/gui/glspectrumview.cpp` (MeasurementChannelPower) | GPL-3.0 | yes | Bin-sum with ENBW correction |
| Spectrum: SNR | done | SDRangel `glspectrumview.cpp` (MeasurementSNR) | GPL-3.0 | yes | Signal vs noise bins |
| Spectrum: occupied bandwidth | done | SDRangel (MeasurementOccupiedBandwidth) | GPL-3.0 | yes | 99 % power method |
| Spectrum: ACP | done | SDRangel (MeasurementAdjacentChannelPower) | GPL-3.0 | yes | Left/right channel ratios |
| Spectrum: THD | done | SDRangel `glspectrumview.cpp` (THD in SNR measurement) | GPL-3.0 | yes | Harmonic bin search |
| Spectrum: SINAD | done | SDRangel (same) | GPL-3.0 | yes | — |
| Spectrum: SFDR | done | SDRangel (same) | GPL-3.0 | yes | Largest spur vs carrier |
| Spectrum: mask test | done | SDRangel (MeasurementMask) | GPL-3.0 | yes | Mask pass/fail counting |
| Spectrum: calibration | done | SDRangel `sdrbase/dsp/spectrumcalibrationpoint.h` | GPL-3.0 | yes | Points per frequency, linear or log interpolation |
| Spectrum: status line with RBW and cursor power | done | — | — | n/a | RBW = ENBW·fs/N |
| Spectrum: phosphor display | done | SDRangel `glspectrumview.cpp` (histogram + stroke/decay) | GPL-3.0 | yes | 2-D hit histogram with decay |
| Spectrum: 3D spectrogram | done | SDRangel `glspectrumview.cpp` (SpectrogramStyle) | GPL-3.0 | yes | Mesh layout; egui custom paint callback |
| Spectrum: spectrum memories | done | SDRangel `spectrumsettings.h` (`SpectrumMemory`) | GPL-3.0 | yes | Stored trace, colour, label |
| Spectrum: export as CSV | done | — | — | n/a | — |
| Spectrum: export as image | done | — | — | n/a | `ViewportCommand::Screenshot` |
| Waterfall: timestamps and time span | done | gqrx `plotter.cpp`; SDRangel `WaterfallTimeUnits` | GPL-3.0 | yes | — |
| Waterfall: Avg/Sync modes | done | gqrx `WATERFALL_MODE_AVG/MAX/SYNC` | GPL-3.0 | yes | Line-per-period vs sync to FFT rate |
| Waterfall: save as image | done | gqrx `plotter.cpp` (waterfall PNG with frequency/time) | GPL-3.0 | yes | — |
| Waterfall: clear | engineering | — | — | n/a | — |
| Waterfall: show/hide | engineering | — | — | n/a | — |
| Waterfall: placement | engineering | SDRangel `m_invertedWaterfall`, `m_waterfallShare` | — | n/a | — |
| Receiver: filter shapes | done | gqrx `src/dsp/rx_filter.cpp` (soft/normal/sharp transition widths) | GPL-3.0 | yes | Transition width per shape |
| Receiver: asymmetric cut | done | gqrx `rx_filter.cpp` (complex band-pass low/high cut) | GPL-3.0 | yes | — |
| Receiver: SSB filter bank | done | SDRangel `plugins/channelrx/demodssb/ssbdemodsink.cpp` (filter bank presets) | GPL-3.0 | yes | — |
| Receiver: RIT | done | — | — | n/a | — |
| Receiver: binaural and flip | done | SDRangel `ssbdemodsink.cpp` (binaural, flip channels) | GPL-3.0 | yes | I→left, Q→right |
| Receiver: NB2 | done | gqrx `src/dsp/rx_noise_blanker_cc.cpp`; SDRangel `wdsp/nob.cpp` | GPL-3.0; GPL-2.0-or-later | yes | Second blanker algorithm and thresholds |
| Receiver: WFM OIRT stereo | done | ITU-R BS.450 (polar-modulation system description) | public spec | yes | 31.25 kHz polar subcarrier |
| Receiver: stereo blend | done | SDR++ `core/src/dsp/demod/broadcast_fm.h` | GPL-3.0 | yes | Blend vs pilot SNR |
| Receiver: RDS AF list | done | redsea `src/group.cc` (AF method A/B) | MIT | yes | AF code → frequency table |
| Receiver: noise reduction for NFM/WFM | done | SDR++ `core/src/dsp/noise_reduction/fm_if.h` | GPL-3.0 | yes | FFT IF noise reduction |
| Receiver: squelch gate and delta squelch | done | SDRangel `plugins/channelrx/demodnfm/nfmdemodsink.cpp` (`m_deltaSquelch`, `m_squelchGate`) | GPL-3.0 | yes | Out-of-band noise vs in-band ratio; gate hold |
| Receiver: CTCSS notch | done | SDR++ `core/src/dsp/noise_reduction/ctcss_squelch.h`; SDRangel nfm | GPL-3.0 | yes | 300 Hz high-pass |
| Receiver: audio high-pass | done | RBJ biquad cookbook | — | n/a | — |
| Receiver: AM boxcar filter | done | — | — | n/a | — |
| Receiver: receive profiles | done | — | — | n/a | — |
| Receiver: audio FFT/waterfall | done | — | — | n/a | Reuse spectrum widget |
| Receiver: AFC | done | SDRangel `plugins/feature/afc/` | GPL-3.0 | yes | Tracking loop on channel offset |
| Receiver: demod scope | research | SDRangel `sdrgui/gui/glscope.cpp` | GPL-3.0 | yes | Trigger modes |
| Receiver: audio analyser | research | SDRangel `plugins/feature/demodanalyzer/` | GPL-3.0 | yes | — |
| Receiver: "no limits" tuning | done | — | — | n/a | — |
| Receiver: off switch per receiver | engineering | — | — | n/a | — |
| Receiver: RNNoise-style denoiser | done | jneem/nnnoiseless (pure Rust port); xiph/rnnoise; SDRangel `plugins/feature/denoiser/`; SDRangel `wdsp/emnr.cpp` | BSD-3; BSD-3; GPL-3.0; GPL-2.0-or-later | yes | nnnoiseless crate at 48 kHz frames of 480; EMNR as non-ML option |
| Recording: per-VFO sound files | done | SDR++ `misc_modules/recorder/src/main.cpp` | GPL-3.0 | yes | Per-stream naming template |
| Recording: skip silence | done | — | — | n/a | — |
| Recording: level meter | done | — | — | n/a | — |
| Recording: choice of folder | done | PolyMeilex/rfd | MIT | yes | Crate |
| Recording: only while squelch open | done | gqrx audio recording "squelch triggered" (`src/qtgui/dockaudio.cpp`) | GPL-3.0 | yes | Min-length/hang |
| Recording: on a schedule | research | SDR++ `misc_modules/scheduler/` | GPL-3.0 | yes | Task model |
| Recording: −6 dB headroom | done | — | — | n/a | — |
| Recording: SigMF IQ | done | sigmf/SigMF `sigmf-spec.md` | CC-BY-SA-4.0 (spec text; implementing the format is fine, do not copy text) | yes | `.sigmf-meta` core fields, datatype names, captures/annotations |
| Recording: `.sdriq` | done | SDRangel `sdrbase/dsp/filerecord.cpp` | GPL-3.0 | yes | Header: rate, centre, start time, sample size, CRC32 |
| Recording: playback seek/loop | engineering | — | — | n/a | — |
| Recording: WAV playback through the audio panel | done | — | — | n/a | — |
| Window: fullscreen F11 | done | — | — | n/a | `ViewportCommand::Fullscreen` |
| Window: light and other themes | done | SDR++ `root/res/themes/*.json` | GPL-3.0 | yes | Colour slot list |
| Window: manual high-DPI scale | done | — | — | n/a | `ctx.set_zoom_factor` |
| Window: editable VFO colours | done | SDR++ `core/src/gui/menus/display.cpp` | — | n/a | — |
| Window: gqrx-style hotkeys | research | gqrx `src/applications/gqrx/mainwindow.cpp` (shortcuts) | GPL-3.0 | yes | Key map list |
| Window: configurable key bindings | engineering | — | — | n/a | — |
| Window: named configurations | engineering | — | — | n/a | — |
| Window: feature presets | engineering | — | — | n/a | — |
| Window: saved panel layout and tiled workspaces | research | rerun-io/egui_tiles | Apache-2.0/MIT | yes | Crate with serde layout |
| Window: reorderable side panel | engineering | — | — | n/a | — |
| Window: scroll to tune | done | — | — | n/a | — |
| Window: release update check | done | GitHub releases API | — | n/a | — |
| Map: rotator control GS-232 | done | SDRangel `plugins/feature/gs232controller/` | GPL-3.0 | yes | GS-232A/B commands (W/C2/S) |
| Map: rotator control SPID | done | SDRangel `gs232controller` (SPID Rot2Prog) | GPL-3.0 | yes | 13-byte frames, pulses per degree |
| Map: rotator control rotctld | done | Hamlib/Hamlib `doc/man1/rotctld.1` | LGPL-2.1+/GPL-2.0+ (LICENSE) | yes | `P az el`, `p`, `S` |
| Map: star tracker | done | SDRangel `plugins/feature/startracker/` | GPL-3.0 | yes | RA/Dec↔Az/El, refraction (Meeus) |
| Map: sky map | done | SDRangel `plugins/feature/skymap/` | GPL-3.0 | yes | — |
| Map: radio astronomy | research | SDRangel `plugins/channelrx/radioastronomy/` | GPL-3.0 | yes | Hydrogen-line integration, LAB survey compare |
| Map: noise figure | research | SDRangel `plugins/channelrx/noisefigure/` | GPL-3.0 | yes | Y-factor with ENR table |
| Map: SID chart | done | SDRangel `plugins/feature/sid/`; NOAA SWPC GOES X-ray JSON | GPL-3.0; US public domain data | yes | VLF level + X-ray flux overlay |
| Map: aircraft database | done | OpenSky aircraft DB (download) | data terms | check | Download on request only |
| Map: airport database | done | davidmegginson/ourairports-data | Unlicense | yes | CSV |
| Map: weather | done for METARs; a weather radar overlay is open | SDRangel `plugins/feature/map/` (tile layers) | GPL-3.0 | yes | Tile source chosen by user |
| Map: OpenSky | done | openskynetwork/opensky-api (REST docs) | GPL-3.0 (client); data terms | yes | `/states/all` fields |
| Map: ACARS merged into aircraft list | done | — | — | n/a | Key by ICAO/registration |
| Map: 3D globe | not planned | SDRangel map (Cesium, Apache-2.0) | GPL-3.0 | yes | Ideas only; egui rendering is new work (L) |
| Map: heat maps | done | SDRangel `plugins/channelrx/heatmap/` | GPL-3.0 | yes | Power-per-position grid |
| Map: imagery | not planned | podusowski/walkers (if tiles are used) | MIT | yes | Crate |
| Map overlay: repeaters | engineering | existing repeater list | — | n/a | — |
| Map overlay: EiBi | research | eibispace.de CSV (download only) | data | check | Column layout |
| Map overlay: other web SDRs | research | OWRX+ `owrx/markers.py`, `owrx/receiverid.py` | AGPL-3.0 | yes | Public receiver list sources |
| DX cluster spots on the spectrum | done | gqrx `src/qtgui/dxc_spots.cpp`, `dxc_options.cpp` | GPL-3.0 | yes | Telnet login, "DX de" line parse, spot expiry |
| Offset and SNR tooltips | engineering | — | — | n/a | — |
| Dropped-frame indicator | engineering | — | — | n/a | — |
| Skimmer: CW | done | OWRX+ `owrx/skimmer.py`; luarvique/csdr-cwskimmer | AGPL-3.0; GPL-3.0 | yes | Many-channel FFT bank + per-bin decoders |
| Skimmer: RTTY | done | same | AGPL-3.0; GPL-3.0 | yes | — |
| Chat | engineering | OWRX+ (feature idea) | — | n/a | — |
| Callsign lookup | research | OWRX+ `owrx/lookup.py`; HamQTH XML API (free) | AGPL-3.0 | yes | Session login + XML fields |
| PSKReporter upload | done | pskreporter.info `pskdev.html` (public IPFIX spec); OWRX+ `owrx/reporting/pskreporter.py` | public spec; AGPL-3.0 | yes | Template IDs, field encodings, 5-min batching |
| WSPRnet upload | done | OWRX+ `owrx/reporting/wsprnet.py` | AGPL-3.0 | yes | POST fields |
| Scanner: level, linger time, interval | research | SDR++ `misc_modules/scanner/src/main.cpp` | GPL-3.0 | yes | Tuning/linger/level state machine |
| Scanner: multi-frequency scan list in CLI | research | osmocom/rtl-sdr `src/rtl_fm.c` | GPL-2.0-or-later (header) | yes | `-f` list, squelch-gated hop |
| Transcription: CUDA/Vulkan Whisper builds | research | tazz4843/whisper-rs `Cargo.toml` features `cuda`, `vulkan` | Unlicense | yes | Feature flags; CI build matrix |
| UX: master volume/mute per tab, per-VFO volume | engineering | — | — | n/a | — |
| UX: dim out-of-range presets | engineering | — | — | n/a | — |
| UX: queue a preset when no VFO exists | engineering | — | — | n/a | — |
| UX: keep VFO labels inside the view | engineering | — | — | n/a | — |
| UX: document double-click and axis drag | engineering | — | — | n/a | — |
| UX: drawn icons instead of emoji | research | lucide-icons/lucide; phosphor-icons/core (untracked RustSDR-icons.zip also present) | ISC; MIT | yes | SVG set |
| UX: "Channels" → "Presets" naming, CLI too | engineering | — | — | n/a | — |
| UX: CLI help text | engineering | — | — | n/a | — |
| UX: `remote state` summary (`--json` raw) | engineering | — | — | n/a | — |
| UX: same meter scale and units desktop/web | engineering | — | — | n/a | — |
| UX: audio resampling for non-48 kHz cards | research | HEnquist/rubato | MIT/Apache-2.0 (LICENSE.txt) | yes | Crate |
| UX: file/audio clock-drift correction | research | rubato async resampler with ratio adjust | MIT/Apache-2.0 | yes | Buffer-fill PI loop driving the ratio |
| Antenna: Yagi | done | DL6WU long-Yagi design rules (textbook) | — | n/a | Element lengths/spacings |
| Antenna: discone | done | textbook formulas | — | n/a | — |
| Antenna: QFH | done | textbook formulas | — | n/a | — |
| Antenna: dish calculator | done | SDRangel `plugins/feature/antennatools/antennatoolsgui.cpp` | GPL-3.0 | yes | Gain, beamwidth, focal length |
| Antenna: SWR/bandwidth estimate | done | — | — | n/a | — |
| Digital FPV ground station: RTP video | research | RFC 3550, RFC 6184 (H.264 RTP) | public spec | yes | Only if wanted |
| Digital FPV ground station: MAVLink | research | mavlink/rust-mavlink | Apache-2.0/MIT | yes | Crate (generated code MIT per mavlink exception) |
| SDRangel long tail: PER tester | excluded (transmits test packets) | SDRangel `plugins/feature/pertester/` | GPL-3.0 | — | Receive half only, if ever |
| SDRangel long tail: IoT and VISA instrument control | research | SDRangel `plugins/feature/visa/` | GPL-3.0 | yes | SCPI over TCP (port 5025) needs no VISA |
| SDRangel long tail: LimeRFE | hardware: LimeRFE | SDRangel `plugins/feature/limerfe/` | GPL-3.0 | yes | — |
| SDRangel long tail: jog dial (ShuttleXpress) | research | SDRangel `plugins/feature/jogdialcontroller/` | GPL-3.0 | yes | HID report layout |
| SDRangel long tail: large frequency display with TTS | research | SDRangel `plugins/feature/freqdisplay/` | GPL-3.0 | yes | — |
| SDRangel long tail: pager message routing | engineering | SDRangel `plugins/feature/messagecenter/` (idea) | — | n/a | — |
| SDRangel long tail: connections view | engineering | — | — | n/a | — |
| Discord presence (low value) | research | SDR++ `misc_modules/discord_integration/` | GPL-3.0 | yes | IPC payload |

### 4. Devices and remote

| TODO item | Kind | Where to look | License | AGPL-OK | What to take |
|---|---|---|---|---|---|
| rtl_tcp "Share this radio" button | done | existing `rustsdr rtl-tcp` | — | n/a | — |
| Remote listening: HTTPS | done | rustls already in Cargo.lock | — | n/a | — |
| Remote listening: Opus audio | research | xiph/opus (libopus) via SpaceManiac/opus-rs or lakelezz/audiopus; browser side WebCodecs `AudioDecoder` (W3C) | BSD-3 (COPYING); Apache-2.0/MIT; ISC | yes | 20 ms frames at 48 kHz, ~24–32 kbit/s mono |
| Remote listening: UDP audio in stereo | research | SDR++ `sink_modules/network_sink/src/main.cpp`; gqrx `src/interfaces/udp_sink_f.cpp` | GPL-3.0 | yes | Raw s16 PCM packetisation |
| Remote listening: audio over TCP | research | SDR++ `network_sink` (TCP server/client mode) | GPL-3.0 | yes | — |
| One output device per VFO | research | SDR++ `sink_modules/audio_sink/` (per-stream sink) | GPL-3.0 | yes | Per-stream device choice; cpal |
| Web receiver: aircraft map | research | Leaflet/Leaflet | BSD-2 | yes | Tile URL from operator |
| Borrowing tools → `RadioJob`s (DAB/DVB-T/band/DV scan, MCP) | done | FPV scan pattern | — | n/a | — |
| Browser: DSP in a Web Worker | done | wasm-bindgen guide, example `wasm-in-web-worker` | MIT/Apache-2.0 | yes | Worker + SharedArrayBuffer/postMessage split |
| Browser: AI analysis via fetch() | engineering | — | — | n/a | — |
| MCP: trunk following | engineering | — | — | n/a | — |
| MCP: drone/radar/DF | hardware: HackRF, KrakenSDR | — | — | n/a | — |
| MCP: recording size check before job start | engineering | — | — | n/a | — |
| Network input: SpyServer | research | SDRangel `plugins/samplesource/remotetcpinput/spyserver.h`, `remotetcpinput.cpp`; SDR++ `source_modules/spyserver_source/src/spyserver_client.cpp` | GPL-3.0 (SDR++'s `spyserver_protocol.h` has no grant: don't copy) | yes | Hello/command IDs, stream modes, message header, gain/decimation |
| Network input: rsp_tcp | done | SDRplay/RSPTCPServer `rsp_tcp.c` | GPL-3.0 | yes | rtl_tcp header + extended command IDs |
| Network input: KiwiSDR | done (password and the browser build open) | jks-prv/kiwiclient `kiwi/client.py`, `kiwi/wsclient.py`; SDRangel `plugins/samplesource/kiwisdr/` | GPL-2.0-or-later (LICENSE); GPL-3.0 | yes | WebSocket handshake, `SET` commands, SND/IQ frames, ADPCM |
| Network input: SDR++ Server | done (settings and zstd open) | SDR++ `core/src/server_protocol.h`, `core/src/server.cpp`, `source_modules/sdrpp_server_source/src/sdrpp_server_client.cpp` | GPL-3.0 | yes | Packet/command types, sample formats, compression |
| Network input: raw IQ over TCP/UDP | done | SDR++ `source_modules/network_source/` | GPL-3.0 | yes | — |
| Network input: sound card as IQ | done | SDRangel `plugins/samplesource/audioinput/` (idea) | — | n/a | cpal stereo → IQ |
| Network input: SigMF file input | done | SigMF spec; SDRangel `plugins/samplesource/sigmffileinput/` | CC-BY-SA-4.0 spec; GPL-3.0 | yes | Meta parsing, multi-capture seek |
| Network input: local loopback input/output | done | SDRangel `localinput`, `localoutput` (idea) | — | n/a | — |
| UDP transport for nodes | engineering | — | — | n/a | — |
| IQ out: IQ over UDP | done | SDRangel `plugins/channelrx/udpsink/` | GPL-3.0 | yes | Format/packet size |
| IQ out: per-channel IQ sink with SigMF | research | SDRangel `plugins/channelrx/sigmffilesink/` | GPL-3.0 | yes | Trigger-based capture |
| IQ out: remote sink with FEC | research | SDRangel `plugins/channelrx/remotesink/` + f4exb/cm256cc | GPL-3.0 | yes | Cauchy MDS block FEC framing |
| IQ out: per-channel rtl_tcp or WebSocket IQ | done | SDRangel `plugins/channelrx/remotetcpsink/` | GPL-3.0 | yes | RTL0/SDRA protocol, WSS |
| Input: invert IQ | done | — | — | n/a | — |
| Input: user decimation | engineering | — | — | n/a | — |
| Input: IQ/DC correction and balance toggles | research | gqrx `src/dsp/correct_iq_cc.cpp`; SDRangel `sdrbase/dsp/dspdevicesourceengine.cpp` | GPL-3.0 | yes | Adaptive DC + IQ imbalance estimator |
| Input: fractional PPM on every radio | engineering | — | — | n/a | — |
| Input: offset tuning | done | librtlsdr already done | — | n/a | — |
| Input: baseband filter bandwidth | engineering | SoapySDR `setBandwidth` already reachable | — | n/a | — |
| Input: antenna choice | engineering | SoapySDR `listAntennas` | — | n/a | — |
| Input: SDRplay IF mode and notch | research | pothosware/SoapySDRPlay3 settings keys (SDRplay API itself closed) | MIT | yes | Setting names via Soapy |
| Input: Airspy HF+ AGC/attenuation/HF LNA | done | airspy/airspyhf `libairspyhf/src/airspyhf.c` | BSD-3 | yes | `set_hf_agc`, `set_hf_att`, `set_hf_lna` vendor requests |
| Input: BladeRF bias tee | research | Nuand/bladeRF `host/libraries/libbladeRF/` | LGPL-2.1 (COPYING) | yes | `bladerf_set_bias_tee` |
| Native Airspy driver | done | airspy/airspyone_host `libairspy/src/airspy.c` | BSD-3 (file header; repo API shows none); `iqconverter_*.c` is Airspy-only, not usable | yes | Vendor requests, packed 12-bit unpack; our own real→IQ converter |
| Native Airspy HF+ driver | done | airspy/airspyhf `libairspyhf/src/` | BSD-3 | yes | Vendor requests, calibration (IQ balancer not ported) |
| Native SDRplay v3 driver | excluded (closed API, no public USB protocol) | keep SoapySDR | proprietary | no | — |
| Native Pluto driver | research | analogdevicesinc/libiio (`iiod-client.c`, IIOD protocol doc); fpagliughi/rust-industrial-io | LGPL-2.1; MIT | yes | IIOD text/binary protocol over USB/IP |
| Native Lime driver | research | myriadrf/LimeSuiteNG | Apache-2.0 | yes | LMS7002M register init, stream packet format |
| Native BladeRF driver | research | Nuand/bladeRF libbladeRF + FPGA image load | LGPL-2.1; HDL MIT | yes | FX3 commands, FPGA upload, sample format |
| FUNcube Pro / Pro+ | research | SDRangel `plugins/samplesource/fcdpro/`, `fcdproplus/`; dl1ksv/gr-fcdproplus | GPL-3.0 | yes | HID command set; IQ via USB audio |
| Perseus | hardware: Perseus | Microtelecom/libperseus-sdr | LGPL-3.0 | yes | FX2 firmware + FPGA load (check bitstream licence) |
| RFspace / NetSDR | research | SDR++ `source_modules/rfspace_source/src/rfspace_client.cpp`; RFspace NetSDR interface spec (public PDF) | GPL-3.0 | yes | Control items over TCP, IQ over UDP |
| Hermes Lite 2 / HPSDR | research | TAPR/OpenHPSDR-Firmware `Protocol 1/Documentation/Metis- How it works_V1.33.pdf`, `Protocol 2/Documentation/openHPSDR Ethernet Protocol v4.4.pdf`; SDR++ `source_modules/hermes_source/src/hermes.cpp`; HL2 wiki protocol page | GPL-3.0; GPL-3.0; no licence (facts only) | yes | Discovery, EP2/EP6 frames, C&C bytes; receive-only |
| Red Pitaya | research | pavel-demin/red-pitaya-notes (HPSDR-compatible SDR) | MIT | yes | Same HPSDR path |
| Fobos | research | rigexpert/libfobos | LGPL-2.1 | yes | USB commands |
| RFNM | research | rfnm/librfnm | MPL-2.0 | yes | USB stream and control |
| Harogic | excluded (proprietary HTRA API) | — | proprietary | no | — |
| Aaronia Spectran | hardware + closed server | SDR++ `source_modules/spectran_http_source/` | GPL-3.0 | yes | HTTP API client; needs the closed RTSA-Suite server |
| HydraSDR | research | hydrasdr/hydrasdr-host `libhydrasdr/` | MIT/BSD (LICENSE.md, from airspyone_host) | yes | Airspy-like vendor requests |
| DragonLabs | excluded (closed `dlcr` SDK) | SDR++ `dragonlabs_source` | proprietary SDK | no | — |
| SDDC / RX888 | research | ik1xpv/ExtIO_sddc; SDR++ `source_modules/sddc_source/` | MIT (LICENSE.txt); GPL-3.0 | yes | FX3 firmware upload, GPIO/attenuator commands, real-sampled ADC → IQ |
| KC SDR | hardware + closed FTDI D3XX | SDR++ `source_modules/kcsdr_source/src/kcsdr.c` | GPL-3.0 | yes | Packet format; FT601 needs a libusb path |
| XTRX | research | myriadrf/libxtrx | Apache-2.0 | yes | — |
| FreeSRP | research | freesrp/libfreesrp | GPL-3.0-or-later (COPYING) | yes | — |
| UmTRX | research | EttusResearch/uhd (UmTRX via Fairwaves fork) | GPL-3.0 (LICENSE.md) | yes | — |
| rigctl `RECORD`/`IQRECORD` | done | gqrx `src/applications/gqrx/remote_control.cpp` (~L783–861) | GPL-3.0 | yes | `U RECORD 1`, `u RECORD`, `\dump_state` list |
| rigctl `AOS`/`LOS` | done | gqrx `remote_control.cpp` (~L251) | GPL-3.0 | yes | Gpredict AOS/LOS handling |
| rigctl `RDS`, `p RDS_*` | done | gqrx `remote_control.cpp` (~L789, 861) | GPL-3.0 | yes | `p RDS_PI`, `RDS_PS_NAME`, `RDS_RADIOTEXT` |
| rigctl allowlist for other hosts | engineering | — | — | n/a | — |
| rigctl client following the rig's dial | done | SDR++ `misc_modules/rigctl_client/src/main.cpp`; Hamlib rigctld protocol | GPL-3.0; LGPL-2.1+ | yes | Poll `f`, IF offset handling |
| REST API with SwaggerUI | done as a plain `/api/docs` page, no SwaggerUI | SDRangel `sdrbase/resources/webapi/doc/swagger/swagger.yaml`; juhaku/utoipa | GPL-3.0; Apache-2.0/MIT | yes | Resource layout; utoipa for OpenAPI generation |
| Reverse API | research | SDRangel (reverse API: settings POSTed to a URL) | GPL-3.0 | yes | Payload shape |
| Scripting API | research | rhaiscript/rhai | Apache-2.0/MIT | yes | Embedded scripting crate |
| WebSocket spectrum server | research | SDRangel `sdrbase/websockets/wsspectrum.cpp` | GPL-3.0 | yes | Binary frame layout |
| MCP tools that manage configurations | engineering | — | — | n/a | — |
| Pi node: setup file on boot partition | done | Raspberry Pi Imager `custom.toml`/firstrun conventions | — | n/a | Read a TOML from `/boot/firmware` |
| Pi node: logs in RAM | research | azlux/log2ram | MIT | yes | tmpfs + periodic sync |
| Pi node: watchdog | done | systemd `WatchdogSec` + sd_notify | — | n/a | — |
| Pi node: A/B updates | research | rauc/rauc | LGPL-2.1 | yes | Slot layout, bundle signing |
| Pi node: WebSocket transport | engineering | snapview/tungstenite-rs | Apache-2.0/MIT | yes | — |
| Pi node: several listeners per radio | engineering | — | — | n/a | — |
| Pi node: Pi's Bluetooth in presence counter | engineering | bluez/bluer | BSD-2 | yes | Hashed identity rule applies |
| HackRF transmit: modulators | done (`crates/sdr-txmodes`, behind the transmit gate) | — | — | — | — |
| HackRF transmit: PTT interlock | done (`crates/sdr-session/src/transmit.rs`) | — | — | — | — |
| HackRF transmit: other TX outputs | partly done: CW, RTTY, PSK31, FT8/FT4, WSPR, SSTV, APRS, POCSAG; others open | — | — | — | — |
| HackRF transmit: JS8 and ATV | done for JS8; ATV and DATV open | — | — | — | — |
| HackRF transmit: as own devices | open (TRANSMISSION.md) | — | — | — | — |

### 7. Release and repository

| TODO item | Kind | Where to look | License | AGPL-OK | What to take |
|---|---|---|---|---|---|
| macOS signing and notarisation | research + account | indygreg/apple-platform-rs `apple-codesign` (rcodesign: sign + notarise from Linux CI) | MPL-2.0 (Cargo.toml) | yes (tool) | Needs a paid Apple Developer ID in a real name: clashes with anonymous publishing |
| Windows code signing | research + account | SignPath Foundation (free for OSS) or Azure Trusted Signing | service | n/a | Identity verification required: same clash |
| Windows packaging verification | research | crabnebula-dev/cargo-packager (NSIS/WiX); volks73/cargo-wix | Apache-2.0/MIT | yes | MSI/NSIS config |
| Linux AppImage | research | linuxdeploy/linuxdeploy; AppImage/appimagetool; cargo-packager | MIT; MIT (LICENSE); Apache-2.0/MIT | yes | AppDir layout |
| Linux .deb with udev rule | done | kornelski/cargo-deb; existing `scripts/pi/99-rustsdr.rules`; SDR++ `make_debian_package.sh` | MIT; GPL-3.0 | yes | `[package.metadata.deb]` assets + postinst `udevadm` |
| Snap/Flatpak | research | Flathub manifest docs; snapcraft | tool | n/a | Neither can install udev rules: document host rule |
| Prebuilt packages and nightly builds | done | axodotdev/cargo-dist; release on every green CI run in `.github/workflows/release.yml` | Apache-2.0/MIT | yes | Installer generation, checksums |
| Pi package for the desktop app | research | cargo-deb + cross-rs/cross for aarch64 | MIT; Apache-2.0/MIT | yes | — |
| Docker image | done | — | — | n/a | Multi-stage, USB passthrough note |
| CHANGELOG.md | done | orhun/git-cliff | Apache-2.0/MIT | yes | Version-only headings (no dates rule) |
| SECURITY.md | done | GitHub private vulnerability reporting | — | n/a | — |
| CONTRIBUTING.md | done | THIRD_PARTY.md rules | — | n/a | — |
| Issue and PR templates | done | GitHub issue forms | — | n/a | — |
| Dependency majors | engineering | `cargo outdated` | — | n/a | — |
| Port: Android | research | SDR++ `android/` (USB permission + fd hand-off); martinmarinov/rtl_tcp_andro- | GPL-3.0; GPL-2.0-or-later (headers) | yes | USB host permission flow, fd → libusb/nusb wrap |
| Port: BSD | engineering | — | — | n/a | — |

### 8. Quality

| TODO item | Kind | Where to look | License | AGPL-OK | What to take |
|---|---|---|---|---|---|
| Overnight soak test | done | — | — | n/a | — |
| Accessibility: AccessKit labels on custom widgets | engineering | AccessKit/accesskit; egui `Response::widget_info` | BSD-3/MIT/Apache | yes | Role/label per custom widget |
| Accessibility: screen-reader use | engineering | — | — | n/a | Test with VoiceOver/NVDA |
| Golden IQ files in `testdata/` | research | recordings listed in the decoder sections above | per file | check | — |
| CAT test against `rigctld -m 1` in CI | done | Hamlib (`apt install libhamlib-utils`) | LGPL-2.1+/GPL-2.0+ (LICENSE) | yes (tool) | Dummy rig model 1 |
| Test with a real panicking plugin | done | — | — | n/a | — |
| Shared code: RS(63,35), RS(44,16), CRC-12, Viterbis, CRC-16s, `round_1km` | engineering | — | — | n/a | Move to sdr-dsp |
| Stale `shortcut:` comments in sdr-remoteid | engineering | — | — | n/a | — |
| Secrets in the OS keychain | research | open-source-cooperative/keyring-rs | Apache-2.0/MIT | yes | Crate |
| CPU: GNSS tracking `sin_cos` per sample | done | PocketSDR `src/sdr_func.c` (carrier mix tables), `src/sdr_ch.c`; gnss-sdr `dll_pll_veml_tracking.cc` | BSD-2; GPL-3.0 | yes | Rotating phasor/LUT NCO; chip index stepped per period |
| CPU: GNSS acquisition | research | PocketSDR `src/sdr_func.c` (code FFT cached, parallel code search); gnss-sdr `pcps_acquisition.cc` | BSD-2; GPL-3.0 | yes | Cache conj(FFT(code)); Doppler by bin shift; slow sweep when tracked |
| CPU: channels at same offset mix/decimate twice | engineering | `Session::pump` | — | n/a | — |
| CPU: LoRa header re-demodulated | engineering | `lora/src/phy.rs` | — | n/a | — |
| CPU: resampler table interpolation per tap | done | liquid `src/filter/src/firpfb.proto.c`, `resamp.proto.c`; SDR++ `core/src/dsp/multirate/polyphase_resampler.h` | MIT; GPL-3.0 | yes | Polyphase bank build and phase stepping |
| CPU: `Fir` complex taps that are real | engineering | — | — | n/a | — |
| CPU: FT8/JS8/WSPR channel filters | research | liquid `src/filter/src/firdecim.proto.c`; kgoba/ft8_lib (FFT waterfall, no per-channel FIR) | MIT; MIT | yes | Decimate first |
| CPU: Meteor LRPT window norm | engineering | `wxsat/src/lrpt.rs` | — | n/a | — |
| CPU: TETRA training search `atan2` | engineering | `tetra/src/burst.rs` | — | n/a | — |
| CPU: DMR/P25/YSF/M17 sync correlators | engineering | `dmr/src/lib.rs` | — | n/a | — |
| CPU: DVB-T/DAB trig per sample, buffers per symbol | research | liquid `src/nco/src/nco.proto.c` | MIT | yes | Phasor NCO |
| CPU: drone classifier LoRa search | engineering | `sdr-session/src/classify.rs` | — | n/a | — |
| CPU: selcall variants on same windows; CTCSS at IF rate | engineering | — | — | n/a | — |
| CPU: DRM equalising, Viterbi allocations, MBE 256-point DFT | engineering | rustfft already used | — | n/a | — |
| CPU: FT8 call-hash table | research | kgoba/ft8_lib `demo/decode_ft8.c` (hash table) | MIT | yes | Fixed-size open-addressing table with ageing |
| CPU: room sweep clone + linear `Found::add` | engineering | — | — | n/a | — |
| CPU: coherent calibration re-FFTs reference | engineering | — | — | n/a | — |
| CPU: sweep hop noise floor three times | engineering | — | — | n/a | — |
| App: long lists laid out every frame | engineering | egui `ScrollArea::show_rows` | — | n/a | — |
| App: device monitor rebuilds rows | engineering | `ui/devmon.rs` | — | n/a | — |
| App: MCP event log serialises to measure | engineering | `sdr-mcp/src/live.rs` | — | n/a | — |
| App: MCP `identify_signal` reads DB per call | engineering | — | — | n/a | — |
| App: `rustsdr radar --adsb` rescans log | engineering | — | — | n/a | — |
| App: ~80 SGP4 look-ups per frame | engineering | — | — | n/a | — |
| Debt: `plugins/channels/dmr` (33, vendor layouts) | research | the decoder sections above Group B | — | — | Real captures needed |
| Debt: `crates/sdr-app` (28) | engineering | — | — | n/a | — |
| Debt: `plugins/channels/tetra` (13, ETSI clauses) | research | ETSI EN 300 392-2 (free) | public spec | yes | Clause checks |
| Debt: `crates/sdr-session` (11) | engineering | — | — | n/a | — |
| Debt: `plugins/channels/gnss` (10) | research | PocketSDR | BSD-2 | yes | — |
| Debt: sonde/drm/ism/acars | research | the decoder sections above | — | — | — |
| Debt: sdr-server, sdr-dsp, js8, sdr-remoteid, others | engineering | — | — | n/a | — |
| Debt: packets, dvbt, atv, cellscan, others | engineering | — | — | n/a | — |
| Debt: device plugins and adapters | engineering | — | — | n/a | — |
| Audio output fails without resampling | done | HEnquist/rubato | MIT/Apache-2.0 | yes | Crate; pick device rate from cpal config |
| Open squelch on noise counts as speech | research | snakers4/silero-vad (ONNX model); kaegi/webrtc-vad; wiseman/py-webrtcvad | MIT; MIT; MIT (LICENSE) | yes | Silero model or WebRTC GMM VAD before Whisper |
| Trunked voice error toast on source switch | engineering | `crates/sdr-app/src/app.rs` | — | n/a | — |
| Rig address test blocks UI 2 s; marking mixes on UI thread | engineering | `ui/transmit.rs`, `ui/mark.rs` | — | n/a | Move to thread |
| Marked recording kept in memory | engineering | `ui/mark.rs` | — | n/a | — |
| Weather-fax charts cut at GPU texture limit | done | `ui/decoders.rs` | — | n/a | Tile by `max_texture_side` |
| Web receiver uncompressed PCM | research | libopus/opus-rs + WebCodecs (see Opus row) | BSD-3; Apache-2.0/MIT | yes | — |
| `rustsdr remote` http only | engineering | rustls in tree | — | n/a | — |
| RDS accented letters | done | redsea `src/text/rdsstring.cc` (G0 code table) | MIT | yes | 256-entry RDS → Unicode map |
| DVB-T service-name accents | research | ETSI EN 300 468 Annex A (free); hsivonen/encoding_rs | public spec; Apache-2.0/MIT | yes | Leading byte selects ISO 8859-x; default ISO 6937 needs own table |
| RBDS uses European PTY table | research | redsea `src/tables.cc` (`getPTYNameStringRBDS`) | MIT | yes | US PTY names |
| M17 lost frames not filled with silence | engineering | M17-Project/M17_spec (frame timing) | GPL-2.0 (spec text, not code) | n/a | 40 ms per frame |
| Browser build runs DSP/FT8 on UI thread | research | see "DSP in a Web Worker" row | MIT/Apache-2.0 | yes | — |

### Best value for effort (reading an open-source project helps)

| # | Item | Source | Effort |
|---|---|---|---|
| 1 | **Done:** Polyphase resampler bank | liquid `firpfb.proto.c` (MIT) | S |
| 2 | **Done:** RDS accents + RBDS PTY table | redsea `rdsstring.cc`, `tables.cc` (MIT) | S |
| 3 | **Done:** DVB-T service-name character sets | ETSI EN 300 468 Annex A + encoding_rs | S |
| 4 | **Done:** Audio output resampling for non-48 kHz cards | rubato (MIT/Apache) | S |
| 5 | **Done:** GNSS tracking phasor NCO | PocketSDR `sdr_func.c` (BSD-2) | S |
| 6 | **Done:** Waterfall Max/Avg/Sync + timestamps, min hold, plot modes, dBm/dBV | gqrx `plotter.cpp` (GPL-3.0) | S |
| 7 | **Done:** Colour maps | viridis family (CC0), Turbo (Apache), SDR++ colormaps | S |
| 8 | **Done:** rigctl RECORD/IQRECORD/AOS/LOS/RDS | gqrx `remote_control.cpp` | S |
| 9 | **Done:** Delta squelch + squelch gate | SDRangel `nfmdemodsink.cpp` | S |
| 10 | **Done:** RNNoise denoiser | nnnoiseless (BSD-3) | S |
| 11 | **Done:** VAD before transcription | Silero VAD / webrtc-vad (MIT) | S |
| 12 | **Done:** Scanner level/linger/interval | SDR++ `scanner/src/main.cpp` | S |
| 13 | **Done:** DX cluster spots | gqrx `dxc_spots.cpp` | S |
| 14 | **Done:** Hamlib dummy rig in CI | Hamlib `rigctld -m 1` | S |
| 15 | GNSS acquisition with cached code FFT | PocketSDR `sdr_func.c` | M |
| 16 | **Done:** Spectrum measurements (channel power, OBW, SNR, ACP) | SDRangel `glspectrumview.cpp` | M |
| 17 | Opus web audio | libopus + opus crate + WebCodecs | M |
| 18 | **Done:** SigMF record and file input | SigMF spec | M |
| 19 | **Half done** (KiwiSDR; SpyServer open): SpyServer + KiwiSDR clients | SDRangel `remotetcpinput`, kiwiclient | M |
| 20 | **Done:** PSKReporter / WSPRnet upload | pskdev IPFIX spec, OWRX+ `reporting/` | M |

Not verified: exact line numbers in gqrx, the krakensdr_pr licence, data terms for OpenSky/EiBi/KC2G, whether nusb works on Android.

## KNOWLEDGE.md sources: code that may now be read and ported

Scope: every project, repo and document named in KNOWLEDGE.md from "Standards and specifications" to the end
(Facts, Design decisions, Parity incl. ISM devices, Libraries, Provenance). Rows that the decoder sections above
already covers say "survey" and add only what is new. TODO.md mapping is left to the other agents.

How licences were checked: `gh api repos/<o>/<r>/license --jq .license.spdx_id` ("gh spdx"). Where that said GPL-2.0,
NOASSERTION or nothing, the LICENSE/COPYING file and the header of the file that matters were read
(`gh api repos/<o>/<r>/contents/<path>`). gpsd (GitLab) came through the GitLab API and its COPYING file. Licence


**Not usable (NO):** Linux `drivers/media/tuners/r820t.c` (SPDX GPL-2.0-only), hackrf repo COPYING (GPL-2.0) where a
file has no or-later header, openipc/devourer (GPL-2.0, no or-later header found), RubyFPV ("Ruby Licence", all rights
reserved), Blacksheep909/ESP32_CRSF_Reader (PolyForm Noncommercial), tesorrells/RF-Drone-Detection (no licence),
chaoyi996/openear (no licence), tomvd/rtl1090xhsi (no licence), bazjo/RS41_Decoding (no licence), the
mode-s.org book junzis/the-1090mhz-riddle (CC BY-NC-SA-4.0: facts and example messages only, no text or code),
gpredict `src/sgpsdp/sgp4sdp4.c` ("All Rights Reserved"), DSD+ and UniTrunker (closed), AppCAD (closed).

---

### Standards and specifications

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| ITU-R M.1371 | ITU recommendation (free text) | facts | — | `plugins/channels/ais` | Nothing more to take | — |
| gpsd "AIVDM/AIVDO decoding" + gpsd repo (gitlab.com/gpsd/gpsd) | BSD-2-Clause (COPYING + header of `test/sample.aivdm`: "BSD terms apply") | YES | `test/sample.aivdm` (120 real sentences with decoded fields written under each), `test/sample.aivdm.js.chk` (expected JSON), `drivers/driver_ais.c` | `plugins/channels/ais` message layer | **New:** BSD-2 golden vectors for every type incl. 6/8/9/14/21/24/27, real data from Schwehr/AISHub. Can be committed (BSD-2) with a THIRD_PARTY row, so CI gets an oracle for the parser. Survey's pyais is a second oracle | `sample.aivdm` + `.chk` (BSD-2) |
| ITU-T G.9959 (Z-Wave) | free ITU text | facts | — | `packets` zwave | survey (zwave) | — |
| mode-s.org decoding guide (= junzis/the-1090mhz-riddle) | CC BY-NC-SA-4.0 (LICENSE file) | **NO** for text/code | Use only the example hex messages and expected values in `content/` as test inputs (facts) | `plugins/channels/adsb` | pyModeS (GPL-3.0) is the code source: survey | example messages (facts) |
| FT4/FT8 QEX paper + `ft4_ft8_protocols.tgz` | public domain (paper §9) | YES | already used (`generator.dat`, `parity.dat`) | `crates/ft8` | Nothing more to take | — |
| WSJT / WSJT-X | GPL-3.0 | YES | survey (ft8/wspr) | ft8, wspr | survey | survey |
| CEPT ERC 70-03, EFIS | public regulator docs | facts | — | `config/*-bands.json` | Nothing more to take | — |
| IARU R1 band plans | public PDF | facts | Cross-check with OpenWebRX+ `bands-r1.json` (AGPL-3.0, see Parity) | `config/decoder-bands.json` | see Parity row | — |
| CGMS LRPT/AHRPT spec; jmfriedt Meteor article | public spec / prose | facts | article's listings call meteor_decoder (GPL-3.0): survey wxsat | wxsat | survey (NRZ-M fix) | — |
| DECT background page | web article | facts | — | dect | Nothing more to take | — |
| DJI DroneID NDSS paper | paper | facts | code: RUB-SysSec/DroneSecurity (AGPL-3.0): survey | remote_id | survey | survey |
| opendroneid-core-c; mavlink.io | Apache-2.0 (gh spdx); mavlink/mavlink generator (L)GPL-3.0, generated code MIT (COPYING) | YES | survey covers core-c. MAVLink: nothing, RustSDR has no MAVLink input (grep) | remote_id | survey closes the 0x0D shortcut. Nothing more | survey |

### Signal identification (SigID / Artemis)

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| AresValley/Artemis | GPL-3.0 (gh spdx) | YES | `artemis/model.py` (`Frequency`: value + free-text description), `artemis/ui/filters.py` (matches any value inside the band), `artemis/utils/sql_utils.py` | `adapters/sigid/src/lib.rs` | Read for the shortcut at line 71 ("two values = range"). Artemis has **no** range rule: it lists every value with its description and filters "any value inside the band". So that shortcut cannot be confirmed upstream. Optional: filter like Artemis does. Nothing to port | — |
| Artemis-Database | no licence file (gh 404); README points to Artemis GPL-3.0; content from sigidwiki | data, download only | — | sigid adapter | Nothing more to take (stays download-on-request) | — |
| sigidwiki | wiki content (CC BY-SA per survey) | data | — | sigid | Nothing more; its recordings are CC BY-SA, so local tests only (survey) | survey |
| dxrobot.gooddx.net, NOAA SWPC | web / US public domain | data | — | space-weather panel | Nothing more to take | — |

### DMR / digital voice / trunking

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| RadioID.net | data service | download only | — | `adapters/radioid` | Nothing more to take | — |
| DSD+ | closed | **NO** | — | — | Feature reference only | — |
| dsd-fme, dsd, mbelib, mbelib-neo, OP25, JMBE, trunk-recorder | survey (ISC with GPL-2.0-only D-Star files; GPL-2.0-or-later; GPL-3.0) | mostly | survey | dmr, sdr-vocoder | survey | survey (dsd-neo fixtures) |
| **USA-RedDragon/dmrgo** | MIT (gh spdx) | YES | `v2/cmd/dmrrf/testdata/xpr8400_bs_voice_weak.cu8` (317 KB) + `xpr8400_bs_voice.txt` (burst-level golden: sample index, CACH, sync distance, burst bits), `xpr8400_gain_sweep.cu8` (512 KB) + `.txt`; `v2/layer2/testdata/{voice,d-sms,h-sms,m-sms,parrot_kerchunk}.bin`, `anytone_aprs.txt`, `v2/data/testdata/anytone_sms_xpr.txt`; `v2/layer2/pdu/`, `v2/layer2/framer/`, `v2/internal/fec/` | `plugins/channels/dmr` (demod, CACH/sync, data/SMS), `crates/sdr-vocoder` | **New, not in survey.** Real RTL-SDR captures (2.048 MS/s cu8) of a Motorola repeater, with burst-exact expected output and a fictional caller ID. A per-burst real-air regression test, and also the weak-signal case. Its layer-2 data/SMS/APRS-over-DMR bursts are vectors for the data path. The Go DMR stack (MIT) can be ported where ours is thin | the cu8 files and .txt/.bin above (MIT) |
| trunkrs.dev | web docs | facts | — | trunking | Nothing more to take | — |
| ETSI TS 102 361, NXDN TS | public standards | facts | — | dmr | Nothing more to take | — |

### TETRA

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| OpenRTX TETRA on Retevis C62 (rtl-sdr.com article) | article | — | — | — | Nothing (radio firmware story). OpenRTX itself: see Mesh/amateur (M17) | — |
| OpenEar (chaoyi996/openear) | no licence (gh) | **NO** | — | — | Nothing | — |
| osmo-tetra / telive / tetra-kit | AGPL-3.0 / GPL-3.0 / GPL-3.0 (gh spdx) | YES | survey | tetra | survey (osmo-tetra tables, dsd-neo real-air IQ) | survey |

### Unintended RF emissions / TEMPEST

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| arXiv 2509.00043 (keyboard RF) | CC BY 4.0 (paper) | YES (text) | no code published with it | Sweep › This computer | Nothing more to take | — |
| rtl-sdr.com articles, tau.ac.il radioexp | articles | facts | — | — | Nothing more to take | — |
| joelewis012/RF_Rosetta | GPL-3.0 (LICENSE file; gh NOASSERTION) | YES | `protocol_db.c` / `.h`: 124 coarse signatures (band, modulation, pulse min/max µs, bandwidth, repeat count) | `crates/sdr-session/src/classify.rs`, ism identify ranker | Low. These are generic category guesses ("Doorbell 433 MHz, 200–600 µs"), not protocols. Could seed a "likely device class" fallback when the ism identify engine finds no family. Leave out its rolling-code and security-note fields (PURPOSE.md) | — |
| TempestSDR | GPL-3.0 (gh) | YES | survey (atv/TEMPEST) | TEMPEST tool | survey | — |

### Passive radar / coherent / direction finding

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| **krakenrf/heimdall_daq_fw** | GPL-3.0 (gh spdx; `rtl_daq.c` header "version 3 … or any later") | YES | `Firmware/_daq_core/rtl_daq.c` (lines ~468–505: control channel picked by `ctr_channel_serial_no`; ~813–835: noise source = `rtlsdr_set_bias_tee_gpio(dev, 0, on)` on that channel only), `config_files/kraken_default/daq_chain_config.ini` (`ctr_channel_serial_no = 1000`, `num_ch = 5`), `Firmware/_daq_core/delay_sync.py` (sample-delay and phase calibration), `Firmware/_testing/unit_test/test_delay_sync.py` | `plugins/devices/coherent/src/lib.rs:60` shortcut, `coherent/src/align.rs` | **Confirms the shortcut's assumption:** the noise source is GPIO 0 (the bias-tee line) of the receiver with serial 1000 (CH0). The shortcut can become a cited fact. delay_sync.py is a second implementation to check align.rs against (iterative delay then phase, how it decides calibration is done) | unit-test generators `gen_*.py` (synthetic) |
| krakenrf/krakensdr_doa (+ petotamas/pyArgus) | GPL-3.0 / GPL-3.0 (gh spdx) | YES | `_sdr/_signal_processing/kraken_sdr_signal_processor.py` `estimate_DOA` (line ~930), pyArgus `directionEstimation.py` (Bartlett, Capon, MEM, MUSIC, ULA/UCA steering vectors) | DF (not built; grep finds no DOA code) | The working DF chain for the same hardware RustSDR already drives coherently | — |
| krakenrf/krakensdr_docs (wiki) | no licence (gh 404) | facts | — | coherent | Nothing more; the code repos above replace it | — |
| krakensdr_pr | repo not found (gh 404) | — | — | — | — | — |
| **30hours/blah2** | MIT (gh spdx) | YES | `src/process/detection/Centroid.cpp`, `Interpolate.cpp` (sub-bin delay/Doppler), `CfarDetector1D.cpp`, `src/process/tracker/Tracker.cpp` (delay + Doppler gates), `src/process/clutter/WienerHopf.cpp`, `src/process/ambiguity/Ambiguity.cpp`; `test/unit/process/ambiguity/TestAmbiguity.cpp` | `crates/sdr-radar` (`cfar.rs`, `track.rs` tracks range only, `eca.rs`) | **New.** Merges neighbouring CFAR hits into one detection, interpolates them between bins (finer range and Doppler than c/fs ≈ 125 m), and tracks in delay and Doppler together. Fewer duplicate and false tracks. Its WienerHopf filter is a second clutter filter to compare with ECA | one RSPduo CPI (`test/data`, MIT) |
| ptrkrysik/multi-rtl | GPL-3.0 (gh spdx) | YES | `python/` sync block | coherent `align.rs` | Nothing more to take: align.rs already does cross-correlation delay/phase | — |
| DeFliTeam/RTL-Passive-Radar | MIT (gh spdx) | YES | — | — | Nothing more to take (no proof two RTLs work, as noted) | — |
| URSI DVB-T paper | paper | facts | — | radar | Nothing more to take | — |

### Drones / FPV

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| sdrstore, chiptron articles | articles | facts | — | classify | Nothing more to take | — |
| tesorrells/RF-Drone-Detection | no licence (gh 404) | **NO** | — | — | Nothing | — |
| lukeswitz/fpv-sdr | MIT (gh spdx) | YES | `fpv_detect.py` (PSD integration, coefficient of variation per channel) | atv scan | Nothing beyond survey's fpv-drone-analog-rs / fpv-viewer-rs | `tests/test_pal_decode.py` (synthetic) |
| isaacbentley/fpv-viewer-rs | GPL-3.0 | YES | survey | atv | survey | — |
| OpenHD/QOpenHD | GPL-3.0 (LICENSE; gh NOASSERTION) | YES | — | — | Nothing: ground-station UI, no RF | — |
| svpcom/wfb-ng | GPL-3.0 | YES | — | — | Nothing: needs a monitor-mode Wi-Fi card, and its payload opens only with the link's own key | — |
| OpenIPC/pixelpilot, gehee/FPVue_android, Consti10/LiveVideo10ms | GPL-3.0 / GPL-3.0 / LGPL-3.0 (gh) | YES | — | — | Nothing: video players for wfb-ng | — |
| RubyFPV | "Ruby Licence" (LICENSE: all rights reserved) | **NO** | — | — | — | — |
| openipc/devourer | GPL-2.0 (gh; no or-later header found) | **NO** | — | — | Not needed (no userspace Wi-Fi driver, as decided) | — |
| OpenIPC org | various | — | — | — | Nothing | — |
| oscarliang FPV channel chart | web | facts | — | `config/drone-bands.json` | Nothing more to take | — |
| ESP32_CRSF_Reader | PolyForm Noncommercial (LICENSE) | **NO** | — | — | CRSF over cable was skipped anyway | — |
| **ExpressLRS/ExpressLRS** (cited via its docs, Provenance) | GPL-3.0 (gh spdx; files have no header, so any GPL-3) | YES | `src/lib/FHSS/FHSS.cpp` (domains: EU868 863.275–869.575 MHz 13 ch, EU433 433.100–434.450 MHz 3 ch, FCC915 40 ch, …; sync channel rule), `src/src/common.cpp` (air-rate table: 900 MHz LoRa BW 500 kHz SF6–SF9, 2.4 GHz LoRa and FLRC rates, packet intervals) | `crates/sdr-session/src/classify.rs` (FHSS/LoRa control-link hints), `config/drone-bands.json` | **New.** Exact ELRS channel grids and SF/BW per packet rate. A hint can become "ExpressLRS EU868, 200 Hz (SF6 BW500)" when the dechirp BW/SF and the channel spacing match, instead of "ELRS/Crossfire-like". Identification only | — |
| Walksnail/DJI notes | articles | facts | — | — | Nothing (encrypted/proprietary links) | — |

### GSM / LTE / mobile

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| gr-gsm, kalibrate-rtl, LTE-Cell-Scanner | GPL-3.0-or-later / BSD-2 / AGPL-3.0 | YES | survey (cellscan, gsm) | cellscan, gsm | survey (MLSE, PBCH/MIB) | survey |

### Devices, drivers, radios

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| **osmocom/rtl-sdr** | gh GPL-2.0, but headers of `librtlsdr.c`, `tuner_e4k.c`, `tuner_fc0012.c`, `tuner_r82xx.c`, `rtl_tcp.c` say "version 2 … or (at your option) any later" | YES | `src/tuner_e4k.c` + `include/tuner_e4k.h`, `src/tuner_fc0012.c` + `include/tuner_fc0012.h`, the E4K/FC0012 hooks in `src/librtlsdr.c`; `rtlsdr_get_tuner_gains` gain lists (`e4k_gains`, `fc0012_gains`, `fc0013_gains`, `fc2580_gains`, `r82xx_gains`) | `plugins/devices/rtlsdr/src/rtl.rs` (E4000 and FC0012 are **detected** at lines 254/269 but have no driver), `plugins/devices/rtltcp/src/lib.rs:161` shortcut | **E4000 and FC0012 sticks work** (port the two tuner files, about 1.2k lines of C, as `e4k.rs`/`fc0012.rs` next to `fc0013.rs`). rtl_tcp clients get correct gain steps for every tuner, which closes that shortcut. The rtl_tcp command set 0x01–0x0e was checked: it matches ours in osmocom and the Blog fork | — |
| rtlsdrblog/rtl-sdr-blog | gh GPL-2.0; headers "or any later" (`librtlsdr.c`, `tuner_r82xx.c`) | YES | already used for V4 | rtlsdr | Nothing more to take: open questions 1, 2 and 11 in `docs/specs/rtlsdr.md` need hardware, not code | — |
| Linux `rtl2832_sdr.c`, `e4000.c`, `fc0012.c`; `r820t.c` | SPDX GPL-2.0-or-later; **r820t.c SPDX GPL-2.0-only** | YES / **NO** (r820t.c) | `e4000.c` has register comments the osmocom file lacks | rtlsdr E4000 port | Second reference for E4000 only. Never read r820t.c | — |
| greatscottgadgets/hackrf | `host/libhackrf/src/hackrf.c` BSD-3 (header); `host/hackrf-tools/src/hackrf_sweep.c` "version 2, or (at your option) any later" (header); repo COPYING GPL-2.0 (firmware) | YES (those two files) | `hackrf.c`: `HACKRF_VENDOR_REQUEST_INIT_SWEEP = 26`, `hackrf_init_sweep` (frequency list, num_bytes multiple of 16384, step, offset, interleaved/linear), `TRANSCEIVER_MODE_RX_SWEEP = 5`; `hackrf_sweep.c` lines ~240–300: each 16384-byte block starts `0x7F 0x7F` + u64 LE frequency | `plugins/devices/hackrf/src/hackrf.rs` (no sweep request today), `crates/sdr-server/src/power.rs`, room sweep | **New.** Firmware sweep mode: the HackRF retunes itself and tags each block with its frequency, so it does not need a USB tune per hop. A 0–6 GHz room sweep or `rustsdr power` takes seconds instead of minutes, and has no settle-time guess. Receive only | — |
| f4exb/libmirisdr-4; Linux `msi2500.c`, `msi001.c` | headers "or any later" (libmirisdr.c); SPDX GPL-2.0-or-later (kernel) | YES | already fully used | msi2500 | Nothing more to take. Open questions 3, 5–9 in `docs/specs/msi2500.md` need hardware | — |
| pothosware/SoapyRemote | BSL-1.0 (gh; SPDX in `common/SoapyRPCPacker.cpp`) | YES | `common/SoapyRPCPacker.cpp`, `SoapyRPCUnpacker.cpp`, `SoapyRemoteDefs.hpp`, `SoapyStreamEndpoint.cpp`, `SoapySSDPEndpoint.cpp`, `client/Streaming.cpp` | new device plugin next to `plugins/devices/soapy` | A native client for existing `SoapySDRServer` hosts without libSoapySDR installed, with SSDP discovery. rustsdr-node stays the main path; this adds interop | — |
| SoapySDR | BSL-1.0 (gh) | YES | already used (headers) | soapy | Nothing more to take | — |
| rtl_tcp docs (k3xec, man page) | docs | facts | source: osmocom `src/rtl_tcp.c` (above) | rtltcp | see osmocom row | — |
| AD-Vega/rtl-power-fftw | GPL-3.0 (gh) | YES | — | power | Nothing more to take (our hop planner is already independent; HackRF sweep is the real gain) | — |
| em28xx cardlist | kernel docs | facts | — | DVB-T finder | Nothing more to take | — |
| Hamlib rigctld man page; gqrx remote | see Design decisions / Parity | | | | | |

### Reference SDR applications

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| SDRangel, gqrx, GNU Radio, gr-inspector | GPL-3.0 (gh) | YES | survey (SDRangel note, gqrx `correct_iq_cc.cpp`, SigMF) | many | survey | survey |
| **SDR++** (AlexandreRouma/SDRPlusPlus) | GPL-3.0 (gh; files have no header, so any GPL-3) | YES | `source_modules/spyserver_source/src/spyserver_client.cpp` + `spyserver_protocol.h`; `source_modules/sdrpp_server_source/src/sdrpp_server_client.cpp`; `core/src/dsp/noise_reduction/fm_if.h` (FFT IF noise reduction for FM), `noise_blanker.h`, `ctcss_squelch.h`; `misc_modules/frequency_manager` (bookmarks) | new network device plugins; `plugins/channels/radio` | **New.** It unblocks the SpyServer and SDR++ Server clients that KNOWLEDGE (Design decisions, Provenance) holds back "until a public protocol description exists". Portable client code now counts. `spyserver_protocol.h` carries an Airspy copyright with no licence line: take its constants and struct layouts as protocol facts and write the client from SDR++'s GPL-3.0 code. fm_if.h is the NFM/WFM noise reduction named as an SDR++ gap | — |
| miweber67/spyserver_client | GPL-3.0 (gh) | YES | `ss_client.cc`, `tcp_client.cc` | SpyServer client | Second, smaller C++ reference | — |
| OpenWebRX / OpenWebRX+ | AGPL-3.0 (gh) | YES | `owrx/service/schedule.py`; `bands-r1.json` | `crates/sdr-app/src/ui/schedule.rs`, `config/decoder-bands.json` | Scheduler: nothing more (ours exists). `bands-r1.json` (IARU R1 bands with per-mode dial frequencies: FT8, FT4, WSPR, FST4, JS8, PSK…) is a cross-check for our dial table. Diff it; do not bundle it as a data feed | — |

### Mesh / IoT / amateur

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| meshtastic/protobufs, MeshCore, ft8_lib, JS8Call / JS8Call-improved | GPL-3.0 / MIT / MIT / GPL-3.0 (gh) | YES | survey (lora, ft8, js8) | lora, ft8, js8 | survey | survey (ft8_lib WAVs, JS8Call-improved `media/tests`) |
| Pi-Star_OS, RasPINE | GPL-2.0 (LICENSE; OS build scripts, no or-later headers) | treat as **NO** | — | rustsdr-node | Nothing to take (image builders) | — |
| **OpenRTX/OpenRTX** (M17, named under TETRA and via M17 in Provenance) | REUSE: M17 code `SPDX GPL-3.0-or-later` (`openrtx/src/protocols/M17/*.cpp`); `tests/unit/assets/**` GPL-3.0-or-later (REUSE.toml); some other files GPL-2.0-only (LICENSES/ has it), not needed | YES (M17 + assets) | `tests/unit/assets/M17_test_baseband.raw` (2.5 MB, int16 at 24 kHz, 5 samples/symbol) + `M17_test_baseband_syncwords.txt` (expected sync positions), `_dc` variant; `tests/unit/M17_demodulator.cpp`, `M17_decoder.cpp`, `M17_viterbi.cpp`, `M17_golay.cpp`, `M17_sms_packet.cpp`; `openrtx/src/protocols/M17/MetaText.cpp`, `SmsPacket.cpp` | `plugins/channels/dmr/src/m17.rs` | **New, not in survey.** A real M17 baseband with known sync positions (including a DC-offset copy) gives a demod and sync regression test. MetaText and SMS packet parsing if ours lacks them | the assets above (GPL-3.0-or-later) |

### rtl-sdr.com tutorial survey

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| ADS-B, ACARS, AIS, STD-C, sonde, APT, LRPT, GNSS, P25, OP25, pager, TETRA, GSM, rtl_433, FT8/WSPR, DRM, SCA tutorials | tutorials | facts | the tools they use are in the survey | the matching decoders | Nothing more to take from the tutorials themselves | — |
| rtl1090xhsi / XHSI | no licence (tomvd/rtl1090xhsi) / GPL (XHSI, SourceForge) | **NO** / not needed | — | PFD/ND view | Nothing (view already built) | — |
| UniTrunker | closed | **NO** | — | trunk | Nothing | — |
| GridTracker | BSD-3 (mattmelling/gridtracker mirror) | YES | — | spot map | Nothing more to take | — |
| Gpredict | GPL-2.0 repo; `sgp4sdp4.c` "All Rights Reserved" | **NO** (sgp4 file) | — | `crates/sdr-sat` uses the `sgp4` crate | Nothing | — |
| GNSS-SDRLIB / RTKLIB | survey | | survey (PocketSDR better) | gnss | survey | survey |
| DREAM + faad2 | survey | | survey | drm, dab | survey | survey |
| nrsc5 (HD Radio) | NOASSERTION | — | — | — | EXCLUDED (proprietary codec) | — |
| simple_ra, AppCAD | not found / closed | — | — | — | Nothing | — |
| PiTX, rpitx | GPL-3.0 | — | — | — | EXCLUDED (transmit) | — |

### Facts established while building

| Fact | Source that could confirm it (licence) | AGPL-OK | Code to read | RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| ADS-B CPR local/global rule | pyModeS (GPL-3.0, survey); mode-s.org examples (facts) | YES / facts | pyModeS `decoder/bds/bds05.py` (survey) | adsb | Nothing more: rule matches the textbook | mode-s.org example pairs as inputs |
| GPS HOW TOW = next subframe | IS-GPS-200 | facts | — | gnss | Nothing more; gps-sdr-sim end-to-end (survey) | survey |
| GLONASS t_k reset per frame | GLONASS ICD | facts | — | gnss | Nothing more to take | — |
| MSi2500 USB reset / hub drop | libmirisdr-4, kernel msi2500 (GPL-2.0-or-later) | YES | `mirisdr_open`/`mirisdr_close` | msi2500 | Nothing: the open hub question is about power, not code | — |
| RTL-SDR bias tee stays on after close | osmocom `src/librtlsdr.c` `rtlsdr_close`, `src/rtl_biast.c` (GPL-2.0-or-later) | YES | as named | rtlsdr | Confirmed by reading: close never touches GPIO 0. Nothing to port | — |

### Design decisions and history

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| SDR++, SDRangel, gqrx, JS8Call (parity goal) | GPL-3.0 | YES | see Reference apps / survey | — | see those rows | — |
| libhackrf (phase 2: "BSD and documented") | BSD-3 (`hackrf.c` header) | YES | sweep mode (Devices row) | hackrf | Sweep mode is the one unused part | — |
| whisper.cpp / whisper-rs | MIT / Unlicense (gh) | YES | already a dependency | transcription | Nothing more to take | — |
| openh264 | BSD-2-Clause (gh spdx) | YES | `codec/decoder/` | dvbt (TS to picture) | L effort, C++ build in-tree. The decision stays "record .ts". Only the licence question is now settled (BSD-2 is fine) | — |
| SpyServer / KiwiSDR "wait for a public protocol description" | SDR++ (GPL-3.0), kiwiclient (GPL-2.0-or-later: LICENSE "version 2 … or any later") | YES | SDR++ rows above; kiwiclient `kiwi/client.py`, `kiwirecorder.py` (WebSocket SND/W/F streams, IMA ADPCM) | network device plugins | **The decision's reason is gone.** Both clients can be ported from code now | public KiwiSDRs (live, user's choice) |
| wfb-ng, DJI O3/O4, Walksnail | see Drones | | | | Nothing | |
| NDSS DroneID | see survey (DroneSecurity AGPL-3.0) | | | | survey | |
| No userspace Wi-Fi driver | devourer GPL-2.0 (NO) | **NO** | — | — | Decision stands; FutureSDR (survey) is the SDR path | — |
| Multi-RTL lessons; KrakenSDR docs | see Passive radar | | heimdall `delay_sync.py` | coherent | see that table | |
| Hamlib (LGPL, reached over the network) | see Parity | | | | | |
| chiptron (Nguyen et al.) OFDM cyclostationary | paper | facts | suscan `cyclo.c` (LGPL-3.0, survey "analysis") | classify | survey | — |

### Parity with other apps (incl. ISM devices)

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| SDR++ inventory | GPL-3.0 | YES | SpyServer/SDR++ Server clients, `fm_if.h` NR, `frequency_manager` (bookmarks) | radio, network inputs | Main gaps named in KNOWLEDGE now have portable code (see Reference apps row). Leave per-item planning to the TODO mapping | — |
| SDRangel inventory | GPL-3.0 | YES | survey note (DVB-T2, DRM tables, VOR/ILS, PSK31…) | — | survey | — |
| gqrx inventory | GPL-3.0 | YES | survey (`correct_iq_cc.cpp`; rigctl RDS/RECORD verbs from `src/applications/gqrx/remote_control.cpp`) | `crates/sdr-rigctl` (shortcut at line 269) | survey | — |
| **Hamlib** (rigctld protocol, Provenance "`\dump_state` from general knowledge") | gh NOASSERTION. COPYING GPL-2.0 + COPYING.LIB LGPL-2.1. `rigs/dummy/netrigctl.c` header "version 2.1 … or any later" (LGPL); `tests/rigctl_parse.c` "version 2 … or any later" plus `SPDX LGPL-2.1-or-later` | YES | `rigs/dummy/netrigctl.c` `netrigctl_open` (the client's exact read order of `\dump_state`: protocol version, model, region, RX/TX range lines, tuning steps, filters, RIT/XIT/IF shift, announces, preamps, attenuators, func/level/parm masks; protocol ≥ 1 adds a `key=value` tail ended by `done`); `tests/rigctl_parse.c` (`dump_state` writer) | `crates/sdr-rigctl/src/lib.rs` `DUMP_STATE` (line ~408) | Turns the general-knowledge layout into a checked one. Port the reader as a test that parses our block the way Hamlib 4.x does. Add the protocol-1 tail (`vfo_ops=`, `ptt_type=`, `done`) if newer clients (WSJT-X, JS8Call via "Hamlib NET rigctl") ask for it | — |
| JS8Call inventory | GPL-3.0 | YES | survey (JS8Call-improved WAVs) | js8 | survey | survey |
| osmocom tools, rtl-power-fftw, kalibrate-rtl | see Devices / survey | | | | Nothing more to take | |
| gr-gsm, LTE-Cell-Scanner, dsd-fme, DSD+ | survey / NO (DSD+) | | | | survey | |
| OpenWebRX+ | AGPL-3.0 | YES | see Reference apps | | `bands-r1.json` cross-check | |
| SoapyRemote | BSL-1.0 | YES | see Devices | | native client | |
| ISM devices (inventory, 433/868/315 MHz, 2.4 GHz) | rtl_433 GPL-2.0-or-later (survey) | YES | survey ism (rtl_433, rtl_433_tests local only) | `plugins/channels/ism` | Nothing beyond the survey. RF_Rosetta (TEMPEST table) only as a coarse class fallback. Receive-only rules stand: no replay, no rolling-code store | survey |

### Libraries used in RustSDR

| Project / doc | Licence (verified how) | AGPL-OK | Code to read (paths) | For which RustSDR part | Gain | Test data |
|---|---|---|---|---|---|---|
| egui | Apache-2.0 per gh (MIT OR Apache-2.0 dual) | YES | dependency | sdr-app | Nothing more to take | — |
| walkers | MIT (gh) | YES | dependency | map | Nothing more to take | — |
| whisper.cpp models | MIT (gh; models downloaded on request) | YES | — | stt | Nothing more to take | — |
| OSM tile policy, MapLibre style spec, PMTiles | policy / BSD-3 (LICENSE.txt) / spec CC0, reference code BSD-3 (LICENSE) | YES | `protomaps/PMTiles` `rust/` if offline tiles are wanted | map | Nothing needed now | — |

### Provenance: rows marked "read by spec author only" or "facts only" whose licence is now usable

"Direct port gains" answers: would porting the code itself, instead of our spec-based version, give something concrete?

| Provenance source | Licence (verified how) | AGPL-OK | Code to read (paths) | RustSDR part | Direct port gains? | Test data |
|---|---|---|---|---|---|---|
| osmocom rtl-sdr `librtlsdr.c`, `tuner_r82xx.c`, `tuner_fc2580.c`, `tuner_fc0013.c`, `rtl_eeprom.c`, `rtl_test.c`; rtl-sdr-blog | GPL-2.0-or-later (headers) | YES | `tuner_e4k.c`, `tuner_fc0012.c`, gain lists | rtlsdr, rtltcp | **For R82xx, FC2580 and FC0013: no.** Values are exact and the open questions need hardware. **Yes for E4000 and FC0012** (detected, not driven) and for the rtl_tcp gain tables | — |
| Linux msi2500/msi001; libmirisdr-4 | GPL-2.0-or-later | YES | — | msi2500 | No: the open questions are hardware behaviour | — |
| JS8Call (spec, messaging, JSC) | GPL-3.0 | YES | survey (JS8Call-improved) | crates/js8 | No beyond the survey. Our modem matches the reference's black-box vectors. The `directed.rs` shortcuts (gates, groups, status) are deliberate omissions (no auto replies) | survey |
| mbelib (ISC), mbelib-neo (GPL-2.0-or-later), JMBE (GPL-3.0), dsd/dsd-fme/OP25 voice placement, dmrgo vocoder (MIT) | as listed (survey re-checked) | YES (not the ACELP tables) | — | sdr-vocoder | **No:** PCM matches the reference vectors sample for sample. Only gain: real chip frames as an ignored test (next row) | — |
| greyfoxsolid/vocoder `test/refframes` + G4KLX prompts | vocoder GPL-3.0 (gh). Prompts: NOTICE says "GPL v2 or later". g4klx/DMRGateway gh GPL-2.0, `DMRGateway.cpp` header "or any later"; `.ambe` files have no header | YES (keep local, do not commit) | `test/refframes/dmr_en_US_dmrgateway.ambe`, `dstar_en_US_ircddbgateway.ambe`, `dstar_en_US_chip_level_db.txt`; g4klx/DMRGateway `Audio/dk_DK.ambe` (+ other languages) | sdr-vocoder tests | Earlier these were used outside the repo only. Now: an `#[ignore]` test (env var path) that runs real DVSI-encoded DMR and D-STAR frames, including Danish, through the FEC and checks pitch and level against the chip-measured file | the .ambe files (local) |
| dsd-fme + SDRTrunk DMR CSBK; DSD-FME NXDN; OP25 P25 phase 2 | ISC/GPL-3.0/GPL-3.0-or-later (survey) | YES | survey | dmr | survey covers it (MFID TSBKs, CSBK names). Add dmrgo (MIT) real IQ (DMR table) | dmrgo cu8 |
| scytale-c (STD-C) | GPL-3.0-or-later (headers, per KNOWLEDGE row) | YES | survey (xng stdc) | stdc | survey; nothing new | survey |
| zilog80 RS `dfm09mod.c`, `m10mod.c`, `m10m20mod.c`, `rs92mod.c`, `imet54mod.c` (facts only) | GPL-3.0 (gh; already in THIRD_PARTY) | YES | `demod/mod/m10m20mod.c` (separate M10 9616 / M20 9600 chip rates, header search), `dfm09mod.c` (`get_SN`/serial channel by frame config, `-ecc` Hamming), `rs92mod.c` (bytes 0A–0B), `demod_mod.c` `find_header` (already ported for RS41) | `plugins/channels/sonde/src/{m10,dfm,rs92}.rs` | **Yes, beyond the survey's PTU and types:** the same header-with-bit-errors and offset tracking the RS41 port gained, now for DFM/M10/M20. Closes the shortcuts at `m10.rs:8` (one slicer for 9616/9600), `dfm.rs:152` (serial channel guess) and `rs92.rs:89` (undocumented bytes) | none in repo; record locally |
| rtl_433 `tpms_*.c` (facts only) | GPL-2.0-or-later (headers) | YES | survey (ism) | ism TPMS | survey; nothing new | survey |
| codec2 (facts only) | LGPL-2.1 (survey) | YES | `src/codec2.c` `codec2_decode_3200/1600` | `crates/sdr-vocoder/src/codec2.rs:310` shortcut (all-zero frame played as silence) | Small: run reference `c2dec` on an all-zero frame to see whether it hums. Then keep or drop the shortcut. The rest is survey (FreeDV) | OpenRTX M17 baseband (above) |
| meshtastic protobufs (".proto read as spec"), MeshCore (MIT, "facts only") | GPL-3.0 / MIT | YES | survey | lora | survey (extra port numbers, TRACE) | — |
| libosmocore `gsmtap.h` (facts only); gr-gsm | GPL-2.0-or-later / GPL-3.0-or-later | YES | survey | gsm | survey | survey |
| Tapparel LoRa report / gr-lora_sdr | GPL-3.0 | YES | survey | lora | survey (soft decisions also settle the inferred bit order) | survey |
| gpsd AIVDM doc ("documentation text only") | BSD-2 | YES | `test/sample.aivdm*` | ais | **Yes:** BSD-2 golden vectors (AIS row above) | yes |
| Hamlib rigctld man page ("no Hamlib source") | LGPL-2.1-or-later | YES | `rigs/dummy/netrigctl.c` | sdr-rigctl | **Yes:** checks DUMP_STATE (Parity row) | — |
| rtl_tcp docs ("no librtlsdr/rtl_tcp source read") | GPL-2.0-or-later | YES | `src/rtl_tcp.c`, gain lists in `librtlsdr.c` | rtltcp | **Yes, small:** gain tables for every tuner. The command set already matches | — |
| "SpyServer and KiwiSDR: no public protocol spec" | SDR++ GPL-3.0; kiwiclient GPL-2.0-or-later | YES | see Design decisions | network inputs | **Yes:** this row can be built now | — |
| KrakenSDR docs/forum ("no heimdall / krakensdr_pr / Multi-RTL source read") | heimdall GPL-3.0; blah2 MIT | YES | `rtl_daq.c`, `delay_sync.py`; blah2 detection/tracker | coherent, sdr-radar | **Yes:** confirms the noise-source channel, and adds a better detection stage | — |
| OpenDroneID README only; Open Drone ID drafts | Apache-2.0 | YES | survey | remote_id | survey (closes 0x0D) | survey |
| FPV / ExpressLRS docs ("no ExpressLRS source read") | GPL-3.0 | YES | `FHSS.cpp`, `common.cpp` | classify | **Yes:** exact ELRS grids and rates | — |
| Artemis-Database README only | Artemis GPL-3.0 | YES | `model.py`, `filters.py` | sigid | No (no range rule upstream) | — |
| bazjo RS41 notes | no licence | **NO** | — | sonde | No; superseded by the RS41 port | — |
| SoapySDR headers (BSL-1.0); Boost.CRC (BSL-1.0); W3C WebUSB/nusb | BSL-1.0 / BSL-1.0 / Apache-2.0-MIT | YES | — | soapy, crc, usb | Nothing more to take | — |
| DAB, DRM, DVB-T, TETRA, GSM, GNSS, DECT, Z-Wave, wM-Bus, AIS, POCSAG/FLEX, RDS, APT/LRPT, WSPR rows ("no GPL source read") | various, all in the survey | — | survey | — | survey answers each (osmo-tetra, SDRangel `modemdrm`, redsea, multimon-ng, wmbusmeters, PocketSDR …) | survey |
| SDR++/SDRangel/gqrx/JS8Call user docs and release notes | GPL-3.0 code now readable | YES | SDR++ rows above; survey for the rest | parity | see Reference apps | — |

---

### The 20 most valuable actions (ranked)

| # | Action | Source (licence) | RustSDR part | Effort |
|---|---|---|---|---|
| 1 | Turn the KrakenSDR noise-source shortcut into a cited fact: GPIO 0 (bias-tee line) on serial 1000, and the noise source is switched on that channel only | heimdall_daq_fw `rtl_daq.c`, `kraken_default/daq_chain_config.ini` (GPL-3.0) | `plugins/devices/coherent/src/lib.rs:60` | S |
| 2 | Add dmrgo's real repeater captures as an ignored real-recording DMR test, with its burst-level golden files; also the SMS/APRS layer-2 bins as data-path vectors | dmrgo `v2/cmd/dmrrf/testdata/*`, `v2/layer2/testdata/*` (MIT) | `plugins/channels/dmr` | S |
| 3 | **Done:** HackRF firmware sweep mode (INIT_SWEEP 26, mode 5, 0x7F7F block header) for `rustsdr power` and the room sweep | libhackrf `hackrf.c` (BSD-3), `hackrf_sweep.c` (GPL-2.0-or-later) | `plugins/devices/hackrf/src/hackrf.rs`, `crates/sdr-server/src/power.rs` | M |
| 4 | SpyServer client | SDR++ `spyserver_source` (GPL-3.0); protocol constants as facts | new network device plugin | M |
| 5 | **Done** (`e4k.rs`, `fc0012.rs`): E4000 and FC0012 tuner drivers (both are already detected) | osmocom `tuner_e4k.c`, `tuner_fc0012.c` (GPL-2.0-or-later); Linux `e4000.c` as second reference | `plugins/devices/rtlsdr` | M |
| 6 | **Done** (`sdr_dev_rtlsdr::tuner_gains`): rtl_tcp client: gain tables for every tuner type | osmocom `librtlsdr.c` gain lists (GPL-2.0-or-later) | `plugins/devices/rtltcp/src/lib.rs:161` | S |
| 7 | Check `DUMP_STATE` with a port of Hamlib's reader; add the protocol-1 `key=value … done` tail if Hamlib 4.x clients need it | Hamlib `rigs/dummy/netrigctl.c` (LGPL-2.1-or-later) | `crates/sdr-rigctl` | S |
| 8 | **Done:** AIS golden-vector test from gpsd's sample file (all types, expected values) | gpsd `test/sample.aivdm`, `.js.chk` (BSD-2, can be committed) | `plugins/channels/ais` | S |
| 9 | M17 demod/sync regression test on OpenRTX's baseband with expected sync positions | OpenRTX `tests/unit/assets/M17_test_baseband*.raw/.txt` (GPL-3.0-or-later) | `plugins/channels/dmr/src/m17.rs` | S |
| 10 | **Done:** DFM/M10/M20/RS92 robustness from zilog80 (header with bit errors, separate M10/M20 rates, serial channel rule, RS92 bytes 0A–0B) | rs1729/RS `m10m20mod.c`, `dfm09mod.c`, `rs92mod.c` (GPL-3.0) | `plugins/channels/sonde` | M |
| 11 | **Done** (`plugins/devices/remote/src/kiwi.rs`): KiwiSDR client | jks-prv/kiwiclient `kiwi/client.py` (GPL-2.0-or-later) | new network device plugin | M |
| 12 | **Partly done** (parabolic sub-bin peak; tracker uses the Doppler range rate): Passive radar: centroid + sub-bin interpolation + delay/Doppler tracker | 30hours/blah2 `Centroid.cpp`, `Interpolate.cpp`, `Tracker.cpp` (MIT) | `crates/sdr-radar` | M |
| 13 | ExpressLRS channel grids and SF/BW per rate in the control-link hint | ExpressLRS `FHSS.cpp`, `common.cpp` (GPL-3.0) | `crates/sdr-session/src/classify.rs`, `config/drone-bands.json` | S |
| 14 | **Done:** NFM/WFM IF noise reduction | SDR++ `core/src/dsp/noise_reduction/fm_if.h` (GPL-3.0) | `plugins/channels/radio` | S |
| 15 | Ignored real-chip vocoder test with G4KLX prompts (incl. `dk_DK.ambe`) and greyfox's chip level file; keep the files local | g4klx/DMRGateway `Audio/*.ambe`, ircDDBGateway `Data/*.ambe` (GPL-2.0-or-later), greyfox `test/refframes` (GPL-3.0) | `crates/sdr-vocoder` | S |
| 16 | Direction finding (Bartlett/MUSIC) on the coherent receiver | krakensdr_doa `estimate_DOA`, pyArgus `directionEstimation.py` (GPL-3.0) | new, on `plugins/devices/coherent` | M–L |
| 17 | Compare align.rs with heimdall's delay/phase calibration; port its unit-test generators | heimdall `delay_sync.py`, `_testing/unit_test/test_delay_sync.py` (GPL-3.0) | `plugins/devices/coherent/src/align.rs` | S |
| 18 | **Done** (`plugins/devices/remote/src/sdrpp.rs`): SDR++ Server client | SDR++ `sdrpp_server_source/src/sdrpp_server_client.cpp` (GPL-3.0) | new network device plugin | M |
| 19 | Native SoapyRemote client with SSDP discovery (no libSoapySDR needed) | SoapyRemote `common/SoapyRPC*.cpp`, `SoapyStreamEndpoint.cpp` (BSL-1.0) | next to `plugins/devices/soapy` | M |
| 20 | Diff our dial-frequency table against OpenWebRX+'s IARU R1 band file. Also settle the codec2 all-zero-frame shortcut with reference `c2dec` | OpenWebRX+ `bands-r1.json` (AGPL-3.0); codec2 (LGPL-2.1) | `config/decoder-bands.json`; `crates/sdr-vocoder/src/codec2.rs:310` | S |

Excluded throughout: anything that transmits outside the HackRF learning gate (rpitx, PiTX), decrypts without the user's own key (wfb-ng
without the link owner's key, TETRA/DMR crypto), and rolling-code fields (RF_Rosetta's rolling-code entries).

## GitHub search: every project found per decoder

For each decoder, Google was searched with `site:github.com` and the decoder's names (plus "decoder", "rtl-sdr", "sdr" and "rust"), and `gh search repos` caught what the web index missed. Every repository found was checked: license (with the file headers where GitHub could not tell), language, activity, what it has that RustSDR lacks, and its test recordings. Projects already covered above say "in survey". The web-search quota ran out before the APRS searches and two signal-identification searches; they were run later and their finds are added below.

### GitHub search: aviation, marine, sondes, SARSAT, CW, RTTY

How it was done: the web searches below (`site:github.com`, mode standard), then `gh search repos` per signal to catch
repos the web index missed (marked "gh search"). Every repo was checked with `gh api repos/<o>/<r>`.
Licence column: "API" = SPDX id from the API; "LICENSE" = I read the licence file; "hdr" = I read a source-file header;
"README" = stated in the README. GPL-2.0 with no "or later" anywhere = GPL-2.0-only = not usable.
Maintained: active = pushed within about a year; slow = 1–3 years; stale = older.
"in survey" = already assessed in `the decoder sections above`; only new facts are given for those.

**The biggest new find for this whole group is Newspicel/sdrmm**: a Rust SDR app, AGPL-3.0-or-later (Cargo.toml +
LICENSE), active, 412 stars. It has decoders for every signal in this list (`crates/channels/src/{adsb,acars,vdl2,ais,dsc,
navtex,inmarsat_stdc,radiosonde,sarsat,morse,cw_skimmer,rtty}.rs`) and, most useful, **small real off-air SigMF
recordings** in `fixtures/` for ADS-B, ACARS, VDL2, AIS, MF DSC, NAVTEX, STD-C, NCDXF CW beacons and DWD RTTY, the
recordings the survey said did not exist. Same licence family and same language as RustSDR, so code can be ported
directly (list it in THIRD_PARTY.md). Per-fixture licence: none stated except the STD-C one (CC BY-SA 4.0, the sigidwiki
capture); the others fall under the repo's AGPL. The ACARS fixture is cut from acarsdec's `test.wav` (LGPL-2.0-only
origin): do not commit that one.

---

#### adsb
Queries: `site:github.com ads-b decoder`, `… ads-b rtl-sdr`, `… mode s 1090 sdr decoder`, `… dump1090`, `… ads-b mode s rust`, `… adsb sdr decoder python`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| xoolive/jet1090 (crate `rs1090`; `xoolive/rs1090` redirects here) | MIT (API + license.md) | yes | Rust | 66 | active | BDS 0,5/0,6/0,8/0,9/1,0/1,7/1,8/1,9/2,0/2,1/3,0/4,0/4,4/4,5/5,0/6,0/6,1/6,2/6,5; Comm-B register inference (`decode/commb.rs`, `bds/penalty.rs`, `density.rs`); TIS-B; surface; Beast/SBS input; native 6 MS/s demod. FLARM decode in `flarm.rs` is **excluded** (proprietary scrambled protocol) | inline unit tests | **Port** `crates/rs1090/src/decode/bds/*.rs` + `commb.rs` (EHS registers in Rust/MIT). Do not port `demod2400.rs`: its comments say it follows dump1090's code, so its MIT label is doubtful |
| rsadsb/adsb_deku | MIT (API + LICENSE-MIT) | yes | Rust | 734 | active | Full DF/ME parse incl. surface position, TC 28/29/31, BDS 1,0/1,7/2,0, Mode A/C (`mode_ac.rs`), no_std | **`libadsb_deku/tests/lax-messages.txt`, 4.7 MB of real hex messages (MIT)** | **Test data** (field oracle for our parser); port `mode_ac.rs` |
| rsadsb/dump1090_rs | GPL-2.0 (LICENSE v2 text; no "or later" in README or `src/*.rs`) | no | Rust | 151 | slow | Rust dump1090 demod | none | Not usable (GPL-2.0-only) |
| meslab/squitterator | MIT (API + LICENSE) | yes | Rust | 0 | active | ACAS, operational status, target state, BDS 1,7/4,0/4,4/4,5/5,0, Gillham | `rec/*.txt` raw message logs (MIT) | Test data; second Rust source |
| asmarques/adsb | Apache-2.0 / MIT (API + both files) | yes | Rust | 18 | active | DF17/18 parser, AVR input | none | Nothing new |
| mgrone/stream1090 | GPL-3.0 (API + LICENSE) | yes | C++ | 68 | active | Mode S framing found by CRC instead of preamble search; tuned FIR sets for 2.4/2.56→8 MS/s (`custom_filters/`) | none | **Idea/port**: we already demod at 8 MS/s; CRC-first framing and its filter taps could lift weak-signal counts |
| PantsForBirds/adsbee | GPL-3.0 (API + LICENSE) | yes | C++ | 356 | active | Embedded 1090 + UAT receiver; ADS-L | `pico/host_test/readsbee_vectors/vectors.json`, **`adsl/adsl_vectors.json`** (GPL-3.0) | Test data, for ADS-L if it is ever added |
| PantsForBirds forks: liunix61/adsbee, gwoplock/ads-bee | GPL-3.0 | — | — | — | — | fork of PantsForBirds/adsbee | — | — |
| fionera/adsb | AGPL-3.0 (API) | yes | Rust | 2 | slow | DB schema and lookup docs, no decoder | none | Nothing new |
| imichaelmoore/adsb-rust-dataset | MIT (API) | yes | Rust | 3 | active | SBS-1 to a log service | none | Nothing new |
| ktauchathuranga/adsb-rx | none (API null, no file) | no | Rust | 16 | active | dump1090 port | none | Not usable (no licence) |
| Wolfrax/spots | GPL-2.0 (LICENSE.txt v2; no header in `radar/*.py`) | no | Python | 17 | active | Pure-Python Mode S | copy of `modes1.bin` | Not usable (GPL-2.0-only) |
| junzis/the-1090mhz-riddle | CC BY-NC-SA 4.0 (LICENSE) | no | book | 132 | active | The Mode S decoding book | — | Not usable (non-commercial); facts only |
| quantumbagel/PyAerial | GPL-3.0 (API) | yes | Python | 5 | active | Wrapper over pyModeS | none | Nothing new |
| jesse-/modeSmon | GPL-3.0 (API) | yes | Python | 2 | stale | Old Mode S tools | none | Nothing new |
| plane-watch/pw-pipeline (fork bluntelk/plane.watch) | GPL-3.0 (API) | yes | Go | 9 | active | Feed aggregation | none | Nothing new |
| cjkreklow/go-adsb forks: bluvec, wingbits, NeuronInnovations | MIT / NOASSERTION (API) | yes | Go | 0 | — | Beast parser | none | Nothing new |
| kletellier/adsb | GPL-2.0 (LICENSE v2) | no | PHP | 7 | stale | DF17 from port 30002 | none | Not usable |
| taterv/Python_ADS-B, adron-s/rx1090, hornig/libdump1090, wnagele/gr-adsb (archived) | none (API null) | no | Python/C | 0–35 | mixed | Small demods | none | Not usable (no licence) |
| Mictronics/readsb | NOASSERTION, archived | — | C | 138 | stale | Predecessor of wiedehopf/readsb | none | Nothing new (use readsb) |
| ADSBexchange/dump978 | GPL-2.0 (API) | — | C | 2 | stale | UAT (US only) | none | Nothing new |
| ketilmo/balena-ads-b, rainerfrey/sdr-java | MIT / none | — | Shell/Java | — | — | Feeder packaging / map | none | Nothing new |
| mspudi/ADSB-Out (fork lyusupov/ADSB-Out) | GPL-3.0 | — | — | — | — | ADS-B transmit | — | **Excluded** (transmit only) |
| dump1090 forks: devbender, caiusseverus, Lii31, kad, jttdev, SkyScraperAI, p4eter, Eventador, sdlyyxy, dextercai, bkerler, Tugzrida, labomb, sjthespian, jpechg; ADSBexchange/readsb | as parent | — | C | 0–9 | — | fork of antirez / MalcolmRobb / mutability / flightaware dump1090 or readsb | — | Nothing new |
| antirez/dump1090, flightaware/dump1090, wiedehopf/readsb, junzis/pyModeS, airframesio/xng | — | — | — | — | — | in survey | — | in survey |
| Newspicel/sdrmm `adsb.rs` | AGPL-3.0-or-later | yes | Rust | 412 | active | Mode S decoder + Beast out | **`fixtures/adsb_offair_2m.sigmf-data`, 3.2 MB, real 1090 MHz, DF4/5/11/17/20/21** | **Test data**: second real ADS-B recording after `modes1.bin`, with Comm-B replies |

#### acars
Queries: `site:github.com acars decoder`, `… acars rtl-sdr`, `… vdl2 vdl mode 2 decoder sdr`, `… acars rust`, `… acars sdr vhf decoder multichannel`; gh search `acars decoder`, `vdl2`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| xoolive/datalink | MIT (API + Cargo.toml) | yes | Rust | 4 | active | VHF ACARS, VDL2 D8PSK and HFDL demods; AVLC, X.25, **XID**; ARINC 620 media advisory/squitter; ARINC 622 **ADS-C**, **CPDLC**, AFN; ARINC 623 ATIS; ATN-B1 CPDLC; MIAM; OHMA; label parsers (OOOI, 16/32/37/5Z/80, weather, position) | `crates/acars/tests/fixtures/*.jsonl` message text (MIT); `vdl2_stations.json` (community station list) | **Port** ADS-C + XID + label parsers: same work as libacars but already Rust/MIT. HFDL demod for the missing HFDL decoder. Station list: download only |
| Newspicel/sdrmm `acars.rs`, `vdl2.rs`, `crates/aviation` | AGPL-3.0-or-later | yes | Rust | 412 | active | ARINC 622/702, FANS text, OOOI, loadsheet, maintenance, military labels, gate texts | **`fixtures/vdl2_offair_48k.sigmf-data` 768 kB real VDL2**; `acars_offair_48k` (from acarsdec `test.wav`, LGPL-2.0-only origin: do not commit); many message-text fixtures | **Test data**: run our VDL2 on the real capture to settle the scrambler `shortcut:` |
| jasonherald/sdr-acars | LGPL-2.0-only (README + LICENSE) | no | Rust | 1 | active | Rust port of acarsdec | acarsdec output snapshots | Not usable |
| rtl-airband/RTLSDR-Airband | GPL-2.0-or-later (hdr `src/rtl_airband.cpp`; API says GPL-2.0) | yes | C++ | 970 | active | FFT channeliser, many AM channels at once | none | Idea for multichannel ACARS |
| junzis/pyVDL2 | GPL-3.0 (API) | yes | Python | 1 | stale | VDL2 in Python | none | Nothing new |
| airframesio/acarsng | MIT (API) | yes | Dart | 7 | stale | Early client | none | Nothing new |
| tabbol/decoder-acars | MIT (API) | yes | C++ | 1 | stale | Copy of JAERO | none | See JAERO (stdc) |
| Beleganjur/flight-decode (gh search) | LGPL-3.0 (LICENSE) | yes | C | 2 | slow | Live ACARS + airport names | none | Nothing new |
| sdr-enthusiasts/sdre-hub | MIT, archived | yes | Rust | 13 | slow | Aggregator | none | Nothing new |
| Crisvirus/acarsinterface, mylk/acars-server | MIT / GPL-2.0 | — | — | — | — | Web UI / server | none | Nothing new |
| ibosoftnet/acars-decoding-library (gh search) | Elastic License 2.0 (LICENSE) | no | Python | 2 | active | ARINC 620 classification | — | Not usable (source-available) |
| airframesio/acars-message-documentation (gh search) | none | no | docs | 59 | active | Message format notes | — | Facts only |
| comcat/acarsx, brmlab/acarsdec, gat3way/rtl_acars_ng, JvanKatwijk/acars-sdrplay, manoeldesouza/acarsrx (Rust), diddy-boy/OFFgrid-SDR | none (API null, no file) | no | C/Rust/HTML | 0–234 | mixed | Small decoders; OFFgrid does ACARS/VDL2/NAVTEX in a browser | — | Not usable (no licence) |
| acarsdec forks: tooowzh, Reoost, BogusCurry; ka9q/libacars; dumpvdl2 forks tinjaw, kanaaan; simeononsecurity/ACARS (installer); 9nut/rtl-sdr (`rtl_acars.c`) | as parent | — | — | — | — | fork of TLeconte/acarsdec, libacars, dumpvdl2 | — | Nothing new |
| TLeconte/acarsdec (now archived, no licence in API), f00b4r0/acarsdec, szpajder/libacars, szpajder/dumpvdl2, TLeconte/vdlm2dec, airframesio/acars-decoder-typescript, airframesio/xng | — | — | — | — | — | in survey | — | in survey |

#### ais
Queries: `site:github.com ais decoder rtl-sdr`, `… ais decoder sdr`, `… ais nmea decoder`, `… ais rust`, `… ais sdr demodulator rust OR python`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| xoolive/ship162 (crate `rs162`) | MIT (API + Cargo.toml) | yes | Rust | 18 | active | IQ demod (AFC, CIC, rate conversion, 96/288 kHz); types 1–27 each in its own file incl. 6/8/9/12/14/15/16/17/20/22/23/25/26; MID→country table; NMEA in/out | **`crates/rs162/data/ais_96k.bin` 8.9 MB IQ** (provenance not stated; repo MIT), `ais_nmea.txt` 32 kB, `country_mid.json` | **Port** the missing type parsers (`src/decode/ais/type{6,8,9,12,14,…}.rs`) and use the IQ as a test |
| squidpickles/ais | Apache-2.0 (API) | yes | Rust | 19 | active | Parser for all 27 types (nom) | inline tests | Second Rust source for the types |
| Newspicel/sdrmm `ais.rs` | AGPL-3.0-or-later | yes | Rust | 412 | active | Burst demod | **`fixtures/ais_offair_24k.sigmf-data` 230 kB real (type 5)**, `ais_position_pre_cpm_240k` | **Test data** (first real AIS IQ we can commit) |
| bcl/aisparser | BSD-style (LICENSE) | yes | C | 126 | active | All types, some ASMs | none | Nothing new beyond libais |
| aduvenhage/ais-decoder (fork lexuanquyen) | MIT (API) | yes | C++ | 42 | stale | NMEA layer | none | Nothing new |
| BertoldVdb/go-ais forks: klyve, zeroXzero, nilsmagnus | MIT (API) | yes | Go | 0–1 | — | Packet codec | none | Nothing new |
| andmarios/aislib (fork mazgied) | GPL-3.0 (API) | yes | Go | 0 | — | Parser | none | Nothing new |
| ianfixes/nmea_plus (fork kngu9), pentlandedge/aisle | Apache-2.0 (API) | yes | Ruby / Erlang | 37 / 7 | slow / active | Parsers | none | Nothing new |
| jamesdalby/nmea | GPL (LICENSE; version not confirmed) | ? | Dart | 7 | stale | NMEA reader | none | Nothing new |
| gla-rad/py_vdes1000 | Apache-2.0 (API) | yes | Python | 2 | active | Driver for a VDES hardware module | none | Nothing new |
| MattCheramie/GopherTrunk `internal/radio/ais` | Apache-2.0 | yes | Go | 188 | active | Small GMSK/NRZI AIS (also ADS-B, ACARS, DSC) | none for these modes | in survey (other groups); nothing new here |
| janmariu/ais, techsolx/ais-python, aaknitt/ais_to_gdl90, rainerfrey/sdr-java | none / MIT | — | — | — | — | Toy parsers | none | Nothing new |
| forks: Johnex, ncorgan (AIS-catcher); mik3y (rtl-ais); pulller, Iamruzi (pyais); rolker (libais); sambaclab (ais); snstac/AIS-catcher (gone) | as parent | — | — | — | — | — | — | — |
| jvde-github/AIS-catcher, M0r13n/pyais, schwehr/libais, dgiardini/rtl-ais, airframesio/xng, adswill/OnAir-SDR | — | — | — | — | — | in survey (OnAir also has `ais_longrange`, `ais_sat`) | — | in survey |

#### dsc
Queries: `site:github.com dsc digital selective calling decoder`, `… dsc rtl-sdr vhf channel 70`, `… dsc decoder sdr marine`, `… dsc rust marine`, `… vhf dsc decoder python`; gh search `digital selective calling`, `dsc decoder`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Newspicel/sdrmm `dsc.rs` (+`frame`, `message`, `demod`, `sensitivity`) | AGPL-3.0-or-later | yes | Rust | 412 | active | VHF + MF/HF DSC with full message parse | **`fixtures/dsc_offair_8k.sigmf-data` 672 kB: a real 2187.5 kHz MF call from a Danish coast station (KiwiSDR)** | **Test data**: first real MF DSC test; compare its symbol repair |
| smittix/intercept | Apache-2.0 (API) | yes | Python | 2521 | active | VHF DSC decoder (`utils/dsc/decoder.py`, `parser.py`), MMSI DB | **`tests/test_dsc.py` 33 kB of message vectors (Apache-2.0)** | Test vectors; nothing else new |
| sailingnaturali/signalk-dsc (gh search) | MIT (API) | yes | JS | 1 | active | Parses DSC NMEA sentences from a radio, no RF | — | Idea: DSC NMEA output format for OpenCPN |
| TheMurusTeam/dsc_db (gh search) | LGPL-2.1 (API) | yes | Python | 0 | active | MMSI → ship name/call sign list | the list itself | Third-party data: download on request only, never bundle |
| jks-prv/KiwiSDR `web/extensions/FSK/DSC.js` | no per-file header; repo `_LICENSE` says "a mix of GPL v2.1/3 and MIT" | ? | JS | 103 | active | HF DSC over all six HF channels | none | Idea only (licence of this file unclear) |
| hightskyroad/vhf-dsc-c, ConnorGibbons/SwiftDSC, darauble/DSC-Decoder-Seed, FractalDoctor/PhosphorDSC (gh search) | none | no | C/Swift/HTML | 0 | active | Small decoders | — | Not usable (no licence) |
| jbirby/DSC-Codec | — | — | — | — | — | repo deleted (404) | — | — |
| blackwellj/vhf-dsc, tomastnc/vhf-dsc-decoder, alemassimo/TAOSW.DSC_Decoder, airframesio/xng, EliasOenal/multimon-ng, MattCheramie/GopherTrunk | — | — | — | — | — | in survey | — | in survey |

#### navtex
Queries: `site:github.com navtex decoder`, `… navtex sdr`, `… sitor-b decoder`, `… navtex rtl-sdr`, `… navtex rust`; gh search `navtex`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Newspicel/sdrmm `navtex.rs` | AGPL-3.0-or-later | yes | Rust | 412 | active | SITOR-B/NAVTEX | **`fixtures/navtex_offair_1k.sigmf-data` 272 kB, real 518 kHz navigational warning (KiwiSDR)** | **Test data** |
| bartelvdh/Navtex | MIT (API + LICENSE) | yes | C | 14 | active | RTL-SDR/SDRplay receiver that decodes 490 and 518 kHz at once from one 504 kHz centre; SQLite store | none | Idea / S port: two channels from one tuning |
| jks-prv/KiwiSDR `web/extensions/FSK/JNX.js`, `CCIR476.js` | GPL-2.0-or-later (hdr JNX.js) | yes | JS | 103 | active | SITOR-B decoder (port of JNX) | none | Readable second source for resync, next to fldigi |
| ckoval7/pydigi | GPL-3.0 (API + LICENSE) | yes | Python | 0 | active | fldigi modems in Python: `modems/navtex.py`, `rtty_decoder.py`, `cw_decoder.py` | examples | Read with fldigi when porting mid-message sync |
| AI5GW/CCIR476 | GPL-3.0 (API) | yes | C++ | 8 | slow | CCIR 476 table and FEC (Arduino); sim examples transmit | none | Nothing new (TX examples excluded) |
| JvanKatwijk/SDRunoPlugin_navtex | GPL-2.0-or-later (hdr `utilities.cpp`; no LICENSE file) | yes | C++ | 13 | slow | SDRuno plugin | none | Nothing new |
| JvanKatwijk/swradio-8 (`decoders/amtor-decoder`) | GPL-2.0-or-later (hdr `main.cpp`; LICENSE file is v2 text) | yes | C++ | 90 | active | AMTOR/SITOR, also RTTY/CW/ACARS decoders | none | Nothing new |
| fventuri/gr-navtex, juerec/decoders, juerec/pc-navtex, flatzmaus/navtex_finder (gh search) | GPL-3.0 (API) | yes | C++/C | 4–13 | slow/stale | GNU Radio wrap of fventuri/navtex; cmd-line FSK + fax; GUI for a hardware receiver; AVR firmware | none | Nothing new |
| pd0wm/navtex, FractalDoctor/PhosphorTEX, bartelvdh/NavtexWebapp, lnitram/navtex-mail, TomHW/Navtex-Parser, fractional-n/sdrsharp-navtex-plugin | none (no licence file) | no | mixed | 0–15 | mixed | Small decoders / closed app pages | — | Not usable |
| gyaresu/sdr (link list); masm10/navtex-decode and msfu101/sdr-examples (404) | — | — | — | — | — | link list / gone | — | — |
| w1hkj/fldigi, fventuri/navtex, on1arf/py-navtexdec, airframesio/xng, f4exb/sdrangel | — | — | — | — | — | in survey | — | in survey |

#### stdc
Queries: `site:github.com inmarsat std-c decoder`, `… inmarsat egc rtl-sdr`, `… inmarsat sdr decoder`, `… inmarsat rust`, `… stdc inmarsat-c egc decoder`, `… inmarsat aero stdc sdr rust OR python decoder`; gh search `inmarsat std-c`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| SarahRoseLives/InmarScope | GPL-3.0 (API) | yes | C++ | 87 | active | Many STD-C and Aero channels at once with call following; `src/decode/egc/egc_decoder.cpp` 47 kB; satellite band plan | none (`TESTING.md` only) | Idea (multichannel) and second source for EGC service tables. Users report the repo is hard to build |
| Newspicel/sdrmm `inmarsat_stdc.rs` (+`packet`, `fields`) | AGPL-3.0-or-later | yes | Rust | 412 | active | NCS common channel: bulletin board, LES announcements, signalling channel | `fixtures/inmarsat_stdc_egc_24k.sigmf-data` 1.3 MB, **CC BY-SA 4.0** (sigidwiki capture, same as xng's) | Test data (keep out of repo unless CC BY-SA is accepted); port of the packet types in Rust |
| SatDump/SatDump `plugins/inmarsat_support` | GPL-3.0 | yes | C++ | 2651 | active | STD-C and Aero pipelines (bundles libacars) | none | in survey (SatDump); nothing new |
| jontio/JAERO (fork bminish), airframesio/aero-cli | MIT / none | — | C++ | 274 / 0 | slow | Aero, not STD-C | none | JAERO in survey; aero-cli not usable (no licence) |
| JJ-RI/inmarsat-receiver (gh search) | none | no | — | 0 | active | ESP32 EGC receiver, README only | — | Not usable |
| thebaldgeek/thebaldgeek.github.io | none | no | notes | 52 | active | Setup notes and decoder list | — | Link list, mentioned once |
| airframesio/xng, alphafox02/inmarsat-sniffer, cropinghigh/inmarsatc, cropinghigh/stdcdec | — | — | — | — | — | in survey | — | in survey |

#### sonde
Queries: `site:github.com radiosonde decoder`, `… radiosonde rtl-sdr`, `… rs41 decoder`, `… radiosonde rust`, `… dfm m10 m20 sonde decoder`, `… radiosonde sdr ttgo rdz`, `… rs92 lms6 meisei imet sonde decoder`; gh search `radiosonde decoder`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| dbdexter-dev/sondedump | MIT (API) | yes | C | 19 | slow | RS41 (+XDATA), **M10 PTU incl. humidity, M20 temperature, DFM-06/09/17 temperature, Meisei iMS-100 and RS-11G, iMet-1/4, Meteolabor SRS-C50, Meteo-Radiy MRZ-N1**; RS/CRC/Manchester | none | **Port** Meisei, SRS-C50, MRZ-N1 and the DFM/M10/M20 PTU. Same types as rs1729 but MIT, so no notice burden beyond THIRD_PARTY.md |
| dbdexter-dev/sdrpp_radiosonde | MIT (API) | yes | C++ | 122 | slow | SDR++ plugin with the sondedump decoders | none | Nothing beyond sondedump |
| Newspicel/sdrmm `radiosonde/` | AGPL-3.0-or-later | yes | Rust | 412 | active | RS41 + PTU, DFM, M10, M20, iMet; **landing forecast** (`forecast.rs`) | synthetic only | Idea: landing prediction; Rust second source for M10/M20 |
| dl9rdz/rdz_ttgo_sonde | GPL-2.0-or-later (`Licenses/README` + SPDX lines) | yes | C++ | 363 | active | RS41, **RS92 with GPS solution (`RX_FSK/src/rs92gps.cpp`)**, DFM, M10/M20, MP3-H1 (MRZ) on an ESP32 | none | Second source for the RS92 position solver (beside xng) |
| diehardsk/RS41-D__RS92-D (gh search) | GPL-3.0 (API + LICENSE) | yes | C | 3 | slow | 1680 MHz RS41-D / RS92-D (US launches) | **`sample_recordings/` RS41-D 13.7 MB, RS92-D 10.5 MB WAV (GPL-3.0)** | Test data if 1680 MHz types are added; low value in Denmark |
| BuloZB/PySonde (gh search) | AGPL-3.0 (API + README) | yes | Python | 0 | active | Python rewrite of rs1729 logic (early) | `1fr.wav`, `5fr.wav`, `119fr.wav` (5.7 MB), AGPL | Test data (older sonde audio; type not stated) |
| DL2MF/OpenWXSDR | Mixed: MIT (LICENSE) for files without a header; many headers GPL-2.0 without "or later"; web UI adds a no-commercial clause | partly | Python, C++ | 42 | active | Version 2 has its own engine: track plausibility filter, a sonde scan with landing pin, several sondes per receiver, overload gain step-down, landing prediction, SondeHub and Chasemapper outputs; its decoders are ports of rs1729 and rdz_ttgo_sonde | none | **Ideas** (TODO.md § 10 Radiosondes); decoder logic from the originals |
| einergehtnochrein/ra-firmware | BSD-3-Clause (LICENSE) | yes | C | — | active | RS41 calibration (`src/rs41/rs41metrology.c`, `rs41calibconfig.c`); LMS6, MRZ, CF-06, GTH3, MTS01, Jinyang, PilotSonde, Windsond, Vikram, NCAR | none | **Port**: RS41 calibration; survey the types we lack |
| projecthorus/horusdemodlib | LGPL-2.1 (API) | yes | C | 104 | active | Horus binary 4FSK and RTTY for amateur balloons (not sondes) | none | Idea: Horus is a missing balloon decoder near the sonde band |
| bastibl/gr-rstt (fork pinkavaj/rstt) | GPL-3.0-or-later (hdr `lib/decoder_impl.cc`) | yes | C++ | 16 | stale | RS92 in GNU Radio | none | Nothing new |
| bazjo/RS41_Decoding | none | no | docs | 71 | stale | RS41 frame documentation | — | Facts only |
| darksidelemm/sondemonitorUtils, tkerr/rpi-sdr | GPL-3.0 / custom | — | Python | 3–11 | stale/slow | Upload utilities / Pi image | none | Nothing new |
| MrARM/lms6, arnobert/rs41_rust (BSD-2), rpratt20/RS41ng (fork of mikaelnousiainen/RS41ng) | — | — | — | — | — | Sonde **transmitter** firmware | — | **Excluded** (transmit) |
| DO2JMG/wsrx, 9A4AM/Radiosonde-decoder(-and-tracker-for-Windows), Hugus/SondeDecoder, djecom1/Radiosonde, DL2MF/OpenWXDeck (gh search) | none / custom | no | mixed | 0–25 | mixed | Wrappers and firmware | — | Not usable (no licence) |
| forks: stsst/RS, daniestevez/RS (rs1729); grundsch, rpratt20 (rdz_ttgo_sonde); snh/radiosonde_auto_rx (gone) | as parent | — | — | — | — | — | — | — |
| projecthorus/radiosonde_auto_rx, rs1729/RS, airframesio/xng, adswill/OnAir-SDR | — | — | — | — | — | in survey (OnAir also has LMS6, GTH, RS92, landing predict, KML/NMEA out in `core/src/sonde/`) | — | in survey |

#### sarsat
Queries: `site:github.com cospas-sarsat 406 decoder`, `… 406 mhz beacon rtl-sdr`, `… epirb elt plb decoder sdr`, `… sarsat beacon decode`, `… 406 beacon rust OR "second generation beacon"`, `… epirb 406 decoder python OR c`; gh search `cospas sarsat`, `dump406`

RustSDR has no SARSAT code yet, so every row below is new ground.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| fredzo/SarsatSDR (gh search) | GPL-3.0-or-later (README + LICENSE + `LICENSES/`) | yes | C++ (Android app) | 1 | active | 1st- and 2nd-generation decoder core (`native/cospas-core/decoder.cpp`) | **`samples/`: about 25 IQ WAVs (FGB, SGB, self-test, fading, polarity, PLL slips, quarter/sub-sample tracking; 5–96 MB each), each with a `.md` of the expected frames** (repo GPL-3.0+, no per-file licence) | **Test data: the best set for the new decoder**; store outside the repo, keep the `.md` expectations as test assertions |
| mebrown47/gr-meosar (gh search) | MIT (API + LICENSE + NOTICE: "clean-room from C/S T.001 and T.018") | yes | C | 1 | active | FGB coherent detect, Doppler/drift, **Chase-II soft BCH**, cross-relay and **weak-burst repeat combining**; SGB PMF-FFT acquisition; built for the 1544 MHz MEOSAR downlink, but the core is per-burst | none | **Port** soft BCH + repeat combining (`core/fgb_demod.c`, `core/fgb_repeat.c`, `core/sgb_rx.c`) |
| moricef/DEC406_SGB (gh search) | MIT (API + LICENSE) | yes | C | 1 | active | SGB-only demod split out of dec406: despread, FFT frequency acquisition, Kalman tracking | `tests/test_sgb_codec.c` 40 kB vectors | Port SGB demod; vectors as tests |
| Newspicel/sdrmm `sarsat.rs` (+`demod`, `message/identity`, `message/position`) | AGPL-3.0-or-later | yes | Rust | 412 | active | 1st-generation burst demod, identity and position parse, tests | synthetic | **Port** the FGB message parser (same licence, Rust) |
| portapack-mayhem/mayhem-firmware `external/epirb_rx` | GPL-2.0-or-later (hdr `beacon.hpp`, `ui_epirb_rx.cpp`) | yes | C++ | 5600 | active | FGB decode: protocol-code tables (`beacon.hpp` 34 kB), country table, beacon list | none | Cross-check our protocol tables. `epirb_tx` **excluded** (transmit) |
| webaugur/sdrpp_cospas_sarsat (gh search) | MIT (LICENSE; API "other") | yes | C++ | 0 | active | SDR++ module: BPSK demod + FGB decoder (24 kB) | none | Small second source |
| mebrown47/leosar-observatory, mebrown47/meosar-observatory (gh search) | GPL-3.0 (API) | yes | C/Python | 0 | active | FGB from the 1544.5 MHz LEOSAR and MEOSAR satellite downlinks, dashboards | none | Idea: satellite downlinks as a second beacon source (L-band, same patch as STD-C) |
| zleffke/gr-sarsat | MIT (API) | yes | GNU Radio | 8 | stale | Early OOT module | none | Nothing new |
| Allen-Sumanth/KrakenSDR-Cospas-Sarsat-Tracker (gh search) | none | no | Python | 0 | active | Direction finding with a coherent SDR | — | Not usable (no licence); idea for DF |
| s21sm/SpaceSec24, smruti1979/epirb_security_poc (gh search) | none | no | Python | 0 | — | Security research on the beacon protocols | — | **Excluded** (attack research, not receive-only decoding) |
| smruti1979/* (RAG/agent/classifier repos, gh search) | none / MIT | — | Python | 0 | — | Not decoders | — | Nothing |
| Ahsan8/dump406 | — | — | — | — | — | 404 (cited in a paper, repo gone) | — | — |
| moricef/dec406 | MIT | yes | C | 8 | active | in survey (missing-decoder row). New facts: it now does **FGB and SGB**; `make demo-real-sgb` downloads a published real SGB SigMF capture (archive licence not stated); `tests/test_sgb_codec.c` 40 kB vectors; `docs/PROTOCOL_COVERAGE.md` | see left | in survey |
| airframesio/xng, adswill/OnAir-SDR | — | — | — | — | — | in survey (OnAir has `sarsat_rx`/`sgb_rx` and `tests/data/sarsat/epirbsignal_223.wav`; its `sarsat_gen`/`sgb_gen` are excluded) | — | in survey |

#### cw
Queries: `site:github.com morse cw decoder`, `… cw skimmer sdr`, `… morse decoder rtl-sdr`, `… cw morse rust decoder`, `… sdr cw decoder`; gh search `morse decoder sdr`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| nextzlog/cw4i | MIT (API + LICENSE + README) | yes | Rust | 12 | active | **Decodes every CW station in the audio band at once**: HSMM timing, small NN gate/confirm (weights in repo, trained by its own `tools/train_confirm`), call-sign grammar, simulator and bench | `lib/tests/*.rs` on simulated signals | **Port as the CW skimmer**: same language, permissive, already streaming and I/O-free (`lib/src`). Better fit than csdr-skimmer (C++) |
| yuvadm/ditdah | MIT (LICENSE; API NOASSERTION) | yes | Rust | 0 | slow | Rust port of ggmorse: automatic pitch and speed | `tests/integration_tests.rs` (generated) | Port the auto-pitch search from here rather than from ggmorse's C++ |
| Newspicel/sdrmm `cw_skimmer.rs`, `morse.rs` | AGPL-3.0-or-later | yes | Rust | 412 | active | Multi-signal skimmer, carrier counting | **`fixtures/morse_ncdxf_offair_2k.sigmf-data` 736 kB, real NCDXF beacon on 14.100 MHz (KiwiSDR)** | **Test data** (the IBP beacons the survey wanted to record) |
| SP5TLS/radio-utils `radio-utils-cw-decoder` | MIT OR Apache-2.0 (API + files) | yes | Rust | 3 | active | no_std streaming decoder (17 kB) | none | Idea; small |
| n9bc/DeepFist | GPL-3.0-or-later (LICENSE; API NOASSERTION) | yes | Python | 10 | active | Neural CW decoder trained on synthetic and on-air CW; ONNX export (model not in repo) | none | Idea only |
| burumdev/morse-codec | MIT (API) | yes | Rust | 9 | slow | Decodes key timings, not audio | tests | Nothing new |
| jks-prv/KiwiSDR `extensions/CW_decoder/uhsdr_cw_decoder.cpp`, `CW_skimmer` | GPL-3.0-or-later (hdr) / no header | yes / ? | C++ | 103 | active | CW decoder, skimmer | none | Nothing new beyond cw4i |
| smittix/intercept `utils/morse.py` | Apache-2.0 | yes | Python | 2521 | active | Goertzel and envelope decoders | `tests/test_morse.py` | Nothing new |
| ag1le/deepmorse-decoder | GPL-3.0 (API) | yes | Python | 26 | stale | CNN-LSTM-CTC | none | Idea only |
| morria/continuous-wave, grahamwhaley/DSPham, malteschmitz/morse, nicolacimmino/MorseDecoder, psa-jforestier/pypymorse, ncw/cwtool | MIT / GPL-3.0 (API) | yes | mixed | 1–46 | mixed | Simple single-signal decoders, optical decoder, tools | none | Nothing new |
| m5evt/unixcw-3.5.1 | GPL-2.0, archived | ? | C | 2 | stale | unixcw copy | none | Nothing new |
| JvanKatwijk/SDRunoPlugin_cwDecoder, sehugg/cwkeras, mfkiwl/hydra (fork dtheriault/hydra), jbm9/sdr_snippets | none | no | mixed | 0–17 | stale | Small decoders | — | Not usable |
| aibolem/morp-n-ifrom (EUPL web page), ghostkernel-core/wb7fhc-cw-decoder (fork, Arduino), alexranaldi/CWSL_DIGI (FT8/WSPR, no CW decode) | various | — | — | — | — | Not CW decoders for us | — | Nothing |
| wd5gnr/cwbeacon | none | — | C | 9 | — | CW beacon transmitter | — | **Excluded** (transmit) |
| luarvique/csdr-skimmer (was csdr-cwskimmer), ggerganov/ggmorse, w1hkj/fldigi, ag1le/morse-wip, hydrastro/mrw, ftl/sdrainer, multimon-ng | — | — | — | — | — | in survey | — | in survey |

#### rtty
Queries: `site:github.com rtty decoder`, `… rtty sdr`, `… rtty baudot ita2 rtl-sdr`, `… rtty rust`; gh search `rtty decoder`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| ok2zaw/IonoTTY (gh search) | GPL-3.0 (API + LICENSE) | yes | C | 5 | active | MMTTY-compatible decoder plus two other decoders | **`WAV-test/set1`, `set2`: about 30 one-MB WAVs: clean, AWGN steps to −6 dB, CCIR good/moderate/poor, flutter, Rayleigh fading, RTTY and CW QRM, drift, off-tune, 50/75 Bd, 850 Hz, reversed (GPL-3.0)** | **Test data**: a ready weak-signal regression set for `rtty.rs` |
| Newspicel/sdrmm `rtty.rs` | AGPL-3.0-or-later | yes | Rust | 412 | active | RTTY decoder | **`fixtures/rtty_dwd_offair_2k.sigmf-data` 320 kB, real DWD 10100.8 kHz 50 Bd 450 Hz (KiwiSDR)** | **Test data** (the DWD recording the survey said was missing); its encoder is for tests only |
| WW2DX/diddle (gh search) | AGPL-3.0 (API) | yes | Rust | 4 | active | `dsp/rtty.rs` (36 kB) and `multi_decoder.rs` (several decoders across the passband), plus the DeepRTTY ONNX model (MIT per its notice) | none | **Port** the multi-decoder (same language and licence). Its `rtty_tx.rs`/`live_tx.rs` are excluded (transmit) |
| e04/DeepRTTY (gh search) | MIT (API) | yes | Python | 3 | active | Neural RTTY decoder; benchmark against fldigi, MMTTY and minimodem with CER by SNR | `benchmarks/results/*.csv` | Idea; its benchmark harness is a model for ours |
| ckoval7/pydigi | GPL-3.0 (API) | yes | Python | 0 | active | fldigi's RTTY decoder in Python | examples | Read with fldigi for the ATC slicer |
| michalfratczak/habdec | GPL-3.0 (API) | yes | C++ | 34 | slow | RTTY for balloons (e.g. 300 Bd 8N2) | none | Idea: balloon RTTY presets |
| bitglue/gr-radioteletype | GPL-3.0-or-later (hdr `lib/baudot_decode_bb_impl.cc`) | yes | GNU Radio | 28 | slow | Async Baudot blocks | none | Nothing new |
| on1arf/rttydec, AI5GW/Baudot-Encode-Decode, fablab-wue/piTelex | GPL-3.0 (API) | yes | Python/C++ | 3–46 | mixed | Simple decoder; Baudot table; teleprinter hardware | none | Nothing new |
| JvanKatwijk/SDRunoPlugin_rtty, JvanKatwijk/swradio-8 `rtty-decoder` | GPL-2.0-or-later (hdr) | yes | C++ | 12–90 | slow/active | RTTY demod | none | Nothing new |
| imaoca/RTTY, bistromath/gr-rtty, raspberrypi/skygate, JackHars/GlassSDR, keijokapp/rtty-decoder-js ("TODO" licence), radiolab81/DWD-RTTY-Decoder | none | no | mixed | 0–37 | mixed | Small decoders | — | Not usable |
| otilrac/csdr | fork of ha7ilm/csdr | — | C | 0 | — | fork | — | — |
| peplin/librtty (fork jonsowman/librtty) | none, archived | — | C++ | 1 | — | RTTY transmit library | — | **Excluded** (transmit) |
| ea2eoe-cmd/OmniSDR, hoanb1/amberwave (gh search) | MIT (API) | yes | Python / C | 23 / 7 | active | Network SDR client; pocket-receiver firmware | not checked | Not checked further |
| n5ac/mmtty, w1hkj/fldigi, luarvique/csdr-skimmer, digirs, sdroxide | — | — | — | — | — | in survey | — | in survey |

---

#### Top finds

The 15 repos most worth acting on that are not in the survey. Effort: S = hours to a day, M = days, L = a week or more.

| # | Repo | What to do | Licence | Effort |
|---|---|---|---|---|
| 1 | Newspicel/sdrmm | Add its real SigMF fixtures as tests: ADS-B, VDL2, AIS, MF DSC, NAVTEX, NCDXF CW, DWD RTTY (AGPL; skip the acarsdec-derived ACARS one, keep the CC BY-SA STD-C one out of the repo). Then read its SARSAT, sonde-forecast and CW-skimmer code | AGPL-3.0-or-later | S (tests) / M (ports) |
| 2 | fredzo/SarsatSDR | About 25 FGB/SGB IQ recordings with expected frames: the test set for the new SARSAT decoder | GPL-3.0-or-later | S |
| 3 | xoolive/jet1090 (`rs1090`) | Port the Comm-B/EHS registers (BDS 4,0/5,0/6,0 and more) and Comm-B inference, in Rust | MIT | M |
| 4 | dbdexter-dev/sondedump | Port Meisei iMS-100/RS-11G, SRS-C50, MRZ-N1 and the DFM/M10/M20 PTU | MIT | M |
| 5 | nextzlog/cw4i | Port as the CW skimmer (all stations in the passband, Rust) | MIT | M |
| 6 | xoolive/ship162 (`rs162`) | Port AIS types 6/8/9/12/14/… and test on its 8.9 MB IQ | MIT | S–M |
| 7 | xoolive/datalink | Port ADS-C, CPDLC, XID and label parsers (Rust); HFDL demod for later | MIT | M |
| 8 | mebrown47/gr-meosar | Port Chase-II soft BCH and repeat combining for weak SARSAT bursts | MIT | M |
| 9 | ok2zaw/IonoTTY | Use its ~30 channel-condition WAVs as an RTTY regression set | GPL-3.0 | S |
| 10 | rsadsb/adsb_deku | Use `lax-messages.txt` (4.7 MB real) as a parser oracle; port Mode A/C | MIT | S |
| 11 | WW2DX/diddle | Port its RTTY multi-decoder (several signals at once) | AGPL-3.0 | M |
| 12 | yuvadm/ditdah | Port ggmorse's automatic pitch/speed from this Rust port | MIT | S |
| 13 | mgrone/stream1090 | Try CRC-first Mode S framing and its 8 MS/s filter taps | GPL-3.0 | M |
| 14 | dl9rdz/rdz_ttgo_sonde | Second source for the RS92 GPS solver (`rs92gps.cpp`) and MP3-H1 | GPL-2.0-or-later | M |
| 15 | portapack-mayhem/mayhem-firmware `epirb_rx` | Check our SARSAT protocol and country tables against `beacon.hpp` | GPL-2.0-or-later | S |

Runners-up: smittix/intercept (Apache-2.0 DSC test vectors, S), moricef/DEC406_SGB (MIT SGB demod, M),
squidpickles/ais (Apache-2.0 Rust AIS types, S), bartelvdh/Navtex (MIT, 490 + 518 kHz from one tuning, S),
PantsForBirds/adsbee (GPL-3.0 ADS-L vectors, S), ckoval7/pydigi (GPL-3.0 readable fldigi NAVTEX/RTTY, S).

### GitHub search: digital, tetra, pager, tones, dect, gsm, cellscan

How this was done: `site:github.com` web searches (48 queries, listed per decoder), every distinct repo checked with
`gh api repos/<o>/<r>` (licence, language, stars, last push, fork/parent). Where the licence was GPL-2.0, NOASSERTION or
none, the LICENSE/COPYING file and one source header were read. Trees were read with `gh api .../git/trees` for repos
that looked useful. "gh" = GitHub's licence field only. Maintained: active = pushed within about a year, slow = 1–3
years, stale = older. "in survey" = already assessed in `the decoder sections above`.

Search budget note: the session's shared web-search limit ran out after 48 queries. Eight planned extra queries were
not run: `dmr 4fsk demodulator`, `nxdn rtl-sdr`, `tetra sds osmo-tetra fork`, `flex pager rust/go`, `lte rust sdr`,
`dect sdr`, `tones multimon`, `d-star rust`. The repos found through the other queries cover these areas, but a
follow-up run of those eight queries is worth doing.

Two repos matter most because they cover almost every decoder here:

- **Newspicel/sdrmm**: AGPL-3.0 (same as ours), **Rust**, 412 stars, active. Its `crates/channels/src/` has dmr,
  dpmr, dstar, nxdn, p25 (+phase2), ysf, m17, tetra, tetrapol, pocsag, flex, **ermes**, selcall, dtmf, dect, gsm,
  **mdc1200, fleetsync, mpt1327, edacs, ltr**. Its `fixtures/` holds **real off-air SigMF captures** with provenance
  in each `.sigmf-meta`: `dmr_call_48k` (PMR446 direct mode, NESDR), `dmr_capacity_plus_48k`,
  `dmr_tier3_control_48k` (Capacity Max CC), `nxdn48_offair_12k` and `nxdn96_offair_48k` (sigidwiki NXDN_IQ.zip, CC
  BY-SA), `p25_mmr_city_offair_48k`, `p25p2_mmr_idle_48k`, `tetra_call_offair_48k` (sigidwiki TETRA_IQ.zip, CC BY-SA,
  MCC 228 MNC 8889 group call), `tetra_scbs_offair_50k`, `tetra_weak_offair_144k`, `flex_p2000_offair_48k` (public
  SpyServer), `flex_us_fragments_48k`, `flex_us_long_address_48k` (FLEX 3200/4), `gsm_dcs1800_arfcn725_541k`
  (cut from the SRLabs `vf_call6` capture, which contains subscriber traffic: use BCCH only), plus
  `dpmr_dsdcc_48k.s16`, `dstar_f1zil_48k.s16`, `ysf_f5zoo_48k.s16`. `fixtures/README.md` gives the expected
  decode of each. **Excluded parts:** `dmr/privacy.rs`, `nxdn/privacy.rs`, `p25/privacy.rs` and `crates/crypto`
  (Basic Privacy and similar maker-wide schemes), `gsm/dedicated.rs` and `gsm/identity.rs` (subscriber signalling
  and mobile identities), `dect/voice.rs`.
- **adswill/OnAir-SDR**: GPL-3.0-or-later (SPDX headers), C++, 1500 stars, active. It is already in the survey for
  Groups E/F, but not for these decoders. `core/src/` has dmr (vendor, xpt, trunk, lrrp, repair), dpmr, dstar, nxdn,
  p25 (+lsm, trunk follow), p25p2, m17, fusion, tetra (+tedS, sds, voice), tetradmo, tetrapol, mpt1327, edacs, ltr,
  smartnet, pager, tones, dect, gsmr (SI, CBCH), and **cell** (LTE search, MIB, SI-RNTI SIBs, PWS, NB-IoT, NR SSB
  and SIB1, UMTS). Its own `docs/REAL-SIGNALS.md` lists every one of these under "Modes with no real recording yet".
  So treat it as a second reference only. `core/src/voicekeys` was not opened; skip it.

---

#### digital

Queries: `dmr decoder`, `dmr rtl-sdr`, `dsd digital speech decoder`, `mmdvm dmr sdr`, `dmr rust`, `nxdn decoder`,
`p25 decoder sdr`, `p25 phase 2 tdma decoder`, `ysf system fusion decoder`, `d-star decoder sdr`,
`m17 demodulator sdr`, `m17 rust`, `dpmr decoder`, `trunking scanner sdr dmr p25`, `ambe imbe vocoder decoder`,
`codec2 rust`, `p25 rust`, `digital voice sdr dmr d-star ysf nxdn` (all with `site:github.com`).

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Newspicel/sdrmm | AGPL-3.0 (gh) | YES | Rust | 412 | active | All our modes in Rust, plus Capacity Max, MDC1200, FleetSync, MPT1327, EDACS, LTR. Real-air fixtures (see top) | **DMR call, Cap+, Capacity Max CC, NXDN48/96, P25 P1 CC, P25 P2, dPMR, D-Star, YSF** (SigMF, expected output in README) | **Test data first**: run every fixture through `plugins/channels/dmr`. Then **port** `mdc1200.rs`/`fleetsync.rs`/`mpt1327.rs` (survey's missing FFSK decoders) and compare `p25.rs`/`nxdn.rs` FEC. Privacy files excluded |
| kchmck/p25.rs | MIT (gh + License) | YES | Rust | 29 | stale | P25 P1 in Rust: `coding/golay.rs`, `hamming.rs`, `bch.rs`, `reed_solomon.rs`, `trellis.rs`, `cyclic.rs`; **data packets** (`data/header.rs`, `payload.rs`, `interleave.rs`, `crc.rs`), TSBK `trunking/` | none | **Port the FEC tables** to replace `p25.rs:6` "written from memory". Port the P25 PDU (data packet) decode, which we lack. Skip `voice/crypto.rs` |
| kchmck/p25rx | GPL-2.0-or-later (License file) | YES | Rust | 42 | stale | RTL-SDR P25 receiver daemon built on p25.rs, with trunking follow | none | Nothing new beyond p25.rs |
| kchmck/imbe.rs | MIT (gh + License) | YES | Rust | 7 | stale | IMBE decoder in Rust (`unvoiced.rs`, `voiced.rs`, `enhance.rs`) | none | Second reference for `crates/sdr-vocoder` IMBE audio |
| OK-DMR/ok-dmrlib | AGPL-3.0 (gh) | YES | Python | 91 | slow | All ETSI DMR FEC with unit tests: **rate ¾ trellis**, VBPTC 128/72 and 32/11, RS(12,9), QR(16,7), Golay(20,8). PDUs: **rate 1 data**, PI header, CSBK. Hytera (HDAP, location, text, registration, radio IP) and Motorola (ARRP, LRRP, TMS, ARS) data | unit tests with hex vectors (`okdmr/tests/dmrlib/etsi/fec/*`) | **Port**: check our rate ¾ table (`fec.rs:527` "from memory") against `trellis.py`. Add rate 1 data (`dmr.rs:591`) and Hytera LP/TMP over DMR data. Use its tests as vectors |
| OK-DMR/dmr-kaitai | AGPL-3.0 (gh) | YES | Kaitai/Python | 30 | slow | Kaitai specs for the same DMR/Hytera/Motorola PDUs | none | Idea only (field maps) |
| XTR1984/lrrpdec | Unlicense (gh + LICENSE) | YES | Python | 6 | stale | LRRP token decoder | none | Check our LRRP token layouts (`lrrp.rs:86` [U]) against it, S |
| raidancampbell/gop25 | GPL-3.0 (gh; README says ported from OP25, SDRTrunk, JMBE, mbelib) | YES | Go | 1 | active | P25 P1 and P2, FEC, TSBK, **SNDCP/PDU data (LRRP, ARS, IPv4)**, IMBE/AMBE+2 | `testdata/vocoder/imbe_golden.pcm` (tiny) | Second source for P25 PDU/SNDCP. SDRTrunk (in survey) is the primary one |
| SAMS0N1TE/LakeShark | GPL-3.0 (gh) | YES | C | 327 | active | ESP32 handheld scanner: DMR, P25 P1 (+LSM), NXDN, FLEX, POCSAG, LTE MIB | `bench/fixtures/dmr_reference_vectors.h/.md`: all 256 Golay(20,8) slot-type codewords and BPTC/RS LC vectors, made with MMDVMHost encoders (GPL-2.0-or-later) | **Test data**: use the DMR FEC vectors in `fec.rs` tests |
| norasector/turbine | GPL-3.0 (gh) | YES | Go | 155 | active | Wideband capture of a whole trunked system; OP25 C4FM demod port; Smartnet | none | Idea only (one wideband capture, many channels) |
| jketterl/digiham | GPL-3.0 (gh) | YES | C++ | 68 | slow | DMR, YSF, D-Star, NXDN, POCSAG (OpenWebRX backend) | none | Nothing new |
| fventuri/gr-digiham | GPL-3.0 (gh) | YES | C++ | 3 | slow | GNU Radio wrapper of digiham | none | Nothing new |
| HB9UF/gr-ysf | GPL-3.0 (gh) | YES | C++ | 60 | stale | YSF FICH, DCH (callsign data channel), VD2 and FR voice | `qa_ysf.cc` unit test | Idea only (DCH layout) |
| argilo/gr-dsd | GPL-3.0 (gh) | YES | C++ | 152 | slow | GNU Radio block around DSD | none | Nothing new |
| ilazim/DSDWeb | GPL-3.0 (gh) | YES | TypeScript | 1 | active | dsd-neo compiled to WebAssembly with a browser UI and trunking | e2e tests only | Nothing new (dsd-neo is in survey) |
| thombles/m17rt | MIT (gh + LICENCE.TXT) | YES | Rust | 7 | slow | M17 modem, LSF, packets, KISS/TNC, Codec 2 adapter, RTL-SDR input | none | Cross-check our `m17.rs` (interleave, puncture, CRC) against it, S |
| M17-Project/m17-tools | GPL-3.0 (gh) | YES | C | 44 | slow | M17 demod/mod CLI tools on libm17 | none | Nothing new (libm17 is in survey) |
| jancona/m17 | Apache-2.0 (gh) | YES | Go | 14 | active | M17 modem, gateway, network clients | gateway audio prompts only | Nothing new |
| AlexandreRouma/m17 | LGPL-3.0 (gh) | YES | C | 2 | stale | Light M17 implementation with libcorrect | libcorrect tests | Nothing new |
| sp5wwp/m17_sdrsharp | GPL-2.0 (COPYING; headers not checked) | treat NO | C# | 1 | active | M17 streams/packets, ECDSA signature check, AES/scrambler decryption | none | Not usable (licence unclear). Its decryption part is excluded anyway |
| G4GUO/m17_core, dkozel/gr-m17 (archived), mobilinkd/m17-gnuradio | no licence (gh, no LICENSE) | NO | C/C++ | 5–27 | mixed | M17 for Pluto/Lime, GNU Radio blocks | none | Not usable |
| scriptjunkie/codec2 | LGPL-2.1-only AND MIT (Cargo.toml; LGPL §3 allows GPL v2-or-later) | YES | Rust | 7 | active | Pure-Rust Codec 2: 3200, 2400, 1600, 1400, 1300, 1200 | none | Cross-check or replace our `codec2.rs`, S |
| nostar/imbe_vocoder (fork: hellocodelinux) | GPL-3.0-or-later (header of `decode.cc`) | YES | C++ | 1 | slow | OP25 IMBE vocoder, standalone | none | Nothing new (OP25 is in survey) |
| janakj/ambe | GPL-3.0 (gh) | YES | C++ | 20 | stale | Tools for DVSI AMBE hardware chips | none | Nothing new |
| OnAir-SDR (dmr, p25, p25p2, nxdn, dpmr, dstar, m17, fusion) | GPL-3.0-or-later (SPDX) | YES | C++ | 1500 | active | DMR vendor/XPT/repair, P25 LSM and trunk follow, MPT1327, EDACS, LTR, Smartnet | none real (its own list) | Second reference only |
| juribeparada/MMDVM_HS | GPL-2.0 (gh); `DMRDMORX.cpp` header "version 2 … or any later" | YES (per file) | C++ | 414 | active | ADF7021 hotspot firmware | none | Nothing new beyond MMDVM (in survey) |
| qradiolink/MMDVM-IQ (fork of g4klx/MMDVM-IQ) | GPL-2.0 (gh); headers not checked | per file | C++ | 0 | active | MMDVM firmware running on SDR IQ instead of a modem board | none | Idea only: an IQ-input MMDVM receive chain to compare with our 4FSK front end |
| DVMProject/dvmfirmware-hs | GPL-2.0 (gh) | per file | C++ | 18 | active | MMDVM_HS-based firmware | none | Nothing new |
| n7tae/doh, iu7igu/hblink3 (fork of kf7eel/hbnet), nonoo/dmrshark (archived) | GPL-2.0 / GPL-3.0 / GPL-3.0 (gh) | — | C++/Python/C | 1–56 | mixed | DMR network clients and servers, Hytera IPSC | none | Nothing new (network, not RF) |
| nostar/MMDVM_CM, juribeparada/MMDVM_CM, nostar/DroidStar, andrewpalumbo/dudestar, ast/wjmmmdvm | no licence (gh) | NO | C++/Rust | 1–343 | mixed | Cross-mode, reflector clients, config notes | none | Not usable, and nothing new |
| yeckel/D-StarBeacon | BSD-2-Clause (gh) | — | C++ | 33 | active | ESP32 + SX127x D-Star beacon | none | **Excluded**: transmit |
| rhodey/radiowitness, robotastic/p25-decoder | no licence (gh) | NO | JS/CMake | 9–28 | stale | P25 archive, P25 decoder scaffold | none | Not usable |
| vaisala/DMRDecode (fork of IanWraith/DMRDecode) | no licence (gh) | NO | Java | 0 | stale | Old Java DMR decoder | none | Not usable |
| msfu101/sdr-examples, azenut/lrrp-decoder, p1337/openear-2, bialybudyn/dsd, rogerclarkmelbourne/vocoder_plugin | repo gone (404) | — | — | — | — | — | — | Nothing |
| argilo/sdr-examples, otilrac/csdr (fork of ha7ilm/csdr), dernasherbrezon/sdr-modem, jketterl/openwebrx and luarvique/openwebrx | GPL-3.0 / none / Apache-2.0 / AGPL-3.0 | — | — | — | — | GNU Radio flowgraphs, DSP library, satellite modem, OpenWebRX (uses digiham) | none | Nothing new |
| Forks that only mirror the original: lb5je, paniscan (of LouisErigHerve/dsd), seanee, peads, JacobHenner (of szechyjs/dsd); TSITS, df7cb (of f4exb/dsdcc); KD4Z, ve2ppj, dk6px, yngwiechou (of g4klx/MMDVM); cainbit, ik4nzd (of g4klx/MMDVMHost); nbgsmk (of MMDVM_FW_CA6JAU); llamaonaskateboard (of boatbod/op25); iamckn-sdr, Bearcatter (of trunk-recorder); Dygear (of kchmck/p25rx); vk1kcm (of m17-tools); nf9k (of g4klx/YSFClients) | — | — | — | — | — | — | — | Forks: nothing new |
| In survey: szechyjs/dsd, lwvmobile/dsd-fme, f4exb/dsdcc, g4klx/MMDVM, g4klx/MMDVMHost, YSFClients, boatbod/op25, osmocom/op25 (mirror), DSheirer/sdrtrunk, DSheirer/jmbe, robotastic/trunk-recorder, MattCheramie/GopherTrunk, mobilinkd/m17-cxx-demod, M17-Project/libm17, f4exb/sdrangel, drowe67/codec2 (fork Beartooth/codec2) | — | — | — | — | — | — | — | in survey |

---

#### tetra

Queries: `tetra decoder`, `tetra rtl-sdr`, `tetra sdr gnuradio`, `tetra rust` (all `site:github.com`).

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Newspicel/sdrmm (tetra) | AGPL-3.0 (gh) | YES | Rust | 412 | active | TETRA burst, coding, cell, MAC, LLC, CMCE, SDS in Rust (`crates/channels/src/tetra/*`) | **`tetra_call_offair_48k`** (sigidwiki CC BY-SA, MCC 228 MNC 8889, D-SETUP and D-TX GRANTED), `tetra_scbs_offair_50k`, `tetra_weak_offair_144k` | **Port** `tetra/coding.rs` and `burst.rs`: real tables in Rust, same licence. They replace every [verify] placeholder in our `coding.rs`. Then use the fixtures as tests |
| portapack-mayhem/mayhem-firmware (tetra_rx) | GPL-3.0 (gh; files carry no header, so any GPL-3) | YES | C++ | 5600 | active | Compact TETRA RX: `tetra_rcpc.cpp`, `tetra_viterbi.cpp`, `tetra_interleave.cpp`, `tetra_descrambler.cpp`, `tetra_crc.cpp` | none | Second source for the coding tables |
| cropinghigh/sdrpp-tetra-demodulator (fork: sdr-stuff) | GPL-3.0 (gh) | YES | C++ | — | slow | SDR++ π/4-DQPSK demodulator plus an osmo-tetra decoder copy. Its `src/decoder/src/crypto/` holds TEA1–3, TAA1 and HURDLE | none | Idea only for the demodulator DSP. **crypto/ excluded** |
| sq5bpf/osmo-tetra-sq5bpf-2 (fork of BorjanEch0/osmo-tetra) | AGPL-3.0 (gh) | YES | C | 25 | active | osmo-tetra plus TEA1 decryption with recovered keys (per the rtl-sdr.com report in the search) | none | **Decryption excluded**. Otherwise the same as osmo-tetra (in survey) |
| itds-consulting/tetra-multiframe-sds | GPL-3.0 (gh) | YES | Python | 29 | stale | Multi-frame SDS reassembly, text and binary (`sds.py`, `multiframe.py`) | none | Check whether our `pdu.rs` joins SDS split over several frames. If not, port, S |
| itds-consulting/tetra-listener | no licence (README only) | NO | Python | 59 | stale | Brmlab listener, voice + SDS | none | Not usable |
| tlm-solutions/tetra-receiver | no licence (gh, no LICENSE) | NO | C++ | 2 | slow | Many TETRA carriers from one SDR, bits sent over UDP | none | Idea only (multi-carrier from one device) |
| Tim---/pytetra | GPL-2.0 (LICENSE; no "or later" in sources) | NO | Python | 3 | stale | TETRA MAC/LLC/MLE/CMCE/MM layers | unit tests | Not usable |
| vgpastor/SDR-Tetra-Plugin | says MIT, but source headers read "Decompiled with JetBrains decompiler … SDRSharp.Tetra.dll" | **NO** | C# | 96 | slow | Full TETRA PHY/MAC/MLE/SDS | none | **Not usable**: decompiled from a closed plugin, so the MIT grant is not valid |
| marenz2569/tetra.nix | no licence (gh) | — | Nix | 6 | stale | Nix packaging of osmo-tetra and tetra-kit | none | Nothing |
| OnAir-SDR (tetra, tetradmo) | GPL-3.0-or-later (SPDX) | YES | C++ | 1500 | active | TMO, DMO, TEDS, SDS, names | none real | Second reference |
| In survey: osmocom/osmo-tetra, sq5bpf/osmo-tetra-sq5bpf, sq5bpf/telive, tetra-kit, dsd-neo, SDRTrunk, GopherTrunk | — | — | — | — | — | — | — | in survey |

---

#### pager

Queries: `pocsag decoder`, `pocsag rtl-sdr`, `flex pager decoder`, `pocsag rust`, `pager sdr pocsag flex` (all `site:github.com`).

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Newspicel/sdrmm (pocsag, flex, ermes) | AGPL-3.0 (gh) | YES | Rust | 412 | active | FLEX with **fragments**, **long addresses**, tone-only pages (`flex/fragments.rs`, `flex/codeword.rs`, `flex/tones.rs`). **An ERMES decoder** (`ermes.rs`): the survey says none exists | **`flex_p2000_offair_48k`** (1600/2 P2000), **`flex_us_fragments_48k`**, **`flex_us_long_address_48k`** (3200/4), all off air | **Port** FLEX long addresses and fragments (our `flex.rs:256` skips long addresses). **Test** on the three real FLEX captures. Correct the survey: ERMES has an open decoder (no networks on air, so still low value) |
| portapack-mayhem/mayhem-firmware (proc_flex, proc_pocsag2) | GPL-3.0 (gh) | YES | C++ | 5600 | active | FLEX (`firmware/baseband/proc_flex.cpp`, 52 kB) with long addresses, FIW/BIW and vector checksums, alpha/numeric/secure/tone types | none | Second source for the FLEX checksums and field layout |
| SAMS0N1TE/LakeShark (pagers) | GPL-3.0 (gh) | YES | C | 327 | active | FLEX and POCSAG (`components/lakeshark/apps/fm/flex.c`, `app-sdk/apps/pagers/`) | `bench/fixtures/flex_gen.c` (a generator) | Third source; the generator could make FLEX vectors |
| jjwbruijn/FLEX-Decoder | GPL-3.0 (gh + LICENSE) | YES | C | 13 | stale | FLEX 1600/2 decoder for AVR (`flexprocess.c`) | none | Idea only (multimon-ng in survey is better) |
| pagermon/pagermon | Unlicense (gh) | YES | JavaScript | 318 | active | Pager message store/UI: capcode aliases, filters, keyword alerts | none | UI ideas: capcode alias list and keyword alert |
| F4JTV/django_pocsag_decoder (old pager_decoder link is gone) | MIT (gh) | YES | Python | 1 | slow | Django web UI around a POCSAG decoder | none | Nothing new |
| AlexandreRouma/SDRPlusPlus `decoder_modules/pager_decoder` | GPL-3.0 (gh) | YES | C++ | 6747 | active | Draft POCSAG module | none | Nothing new |
| jketterl/digiham (pocsag_decoder) | GPL-3.0 (gh) | YES | C++ | 68 | slow | POCSAG | none | Nothing new |
| porjo/hamsdr | GPL-2.0 (LICENSE) | — | Go | 40 | stale | rtl_fm-like scanner, no pager decoding | none | Nothing |
| yuvadm/gascop, cmar0ck/RasPOC, dhogborg/go-pocsag | no licence (gh, README only) | NO | C/Shell/Go | 17–43 | stale | POCSAG decoder, multimon wrapper, POCSAG parser | none | Not usable |
| vladkorotnev/pocsag2sdr (fork of avk-sw), rwth-afu/UniPager, baycom/rps, on1arf/pocsag (fork: dmahony) | various | — | — | — | — | POCSAG/FLEX/restaurant pager transmitters | — | **Excluded**: transmit |
| DanNixon/dapnet-api-rust | MIT (gh) | YES | Rust | 1 | active | DAPNET network API client | none | Nothing (network sending) |
| craSH/flex (fork of dl1com/flex) | GPL-3.0 | — | — | — | — | — | — | Fork; dl1com/flex in survey |
| In survey: EliasOenal/multimon-ng (forks Smith-fms, czenzel), dl1com/flex, SDRTrunk, GopherTrunk | — | — | — | — | — | — | — | in survey |

---

#### tones

Queries: `ctcss dcs decoder`, `dtmf decoder sdr`, `selcall zvei ccir decoder`, `dtmf rust goertzel`,
`ctcss tone squelch rtl-sdr` (all `site:github.com`).

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| rtl-airband/RTLSDR-Airband | GPL-2.0-or-later (headers of `src/ctcss.cpp`, `src/rtl_airband.cpp`) | YES | C++ | 970 | active | Per-channel CTCSS detector with false-detect handling; `src/test_ctcss.cpp` unit tests | test signals made in `generate_signal.cpp` | Compare our `sdr-dsp/tone.rs` CTCSS with its detector and port its tests, S |
| Newspicel/sdrmm (selcall, dtmf, mdc1200, fleetsync) | AGPL-3.0 (gh) | YES | Rust | 412 | active | Selcall, DTMF, and **MDC1200 and FleetSync I/II** (1200/2400 Bd FFSK, two lanes) | generated fixtures only (`selcall_ccir1_48k`, `selcall_zvei1_48k`) | **Port** `mdc1200.rs` and `fleetsync.rs` (Rust, same licence). This is the survey's top tones addition, done in Rust |
| samuel/go-dsp | MIT (gh) | YES | Go | 63 | active | DTMF decoder | **`dtmf/testdata/0123456789-50ms-44100.wav`, `1223445-50ms-8000.wav`, `AB1919ps-50ms-8000.wav`** (MIT) | **Test data** for the DTMF decoder, S |
| bert2/DtmfDetection (fork: apdevelop, LGPL-3.0) | MIT (gh) | YES | C# | 46 | slow | Goertzel DTMF with integration tests | `test/integration/testdata/short_dtmf_sequence.mp3`, `long_dtmf_tones.mp3`, `stereo_dtmf_tones.wav` (MIT) | Test data (convert the mp3 files to wav) |
| gdereese/dtmf (fork: jamsea) | MIT (gh) | YES | Python | 0 | slow | DTMF tools | `tests/dtmf_digits.wav` (MIT) | Test data |
| OnAir-SDR (tones, multitone) | GPL-3.0-or-later (SPDX) | YES | C++ | 1500 | active | Sequential tones (`seq_decoder.cpp`), Multitone FFSK | `tests/data/multitone/owner_multitone_8k_s8.raw` (licence not stated) | Second reference; do not ship that file |
| mboehn/py5mon | CC BY-SA 3.0 (LICENSE) | NO | Python | 7 | stale | CCIR 5-tone | none | Not usable (CC BY-SA 3.0 is not GPL-compatible) |
| westphae/selcald | GPL-2.0 (LICENSE; headers not checked) | treat NO | Python | 8 | stale | **Aviation SELCAL** (two-tone HF, ARINC 714): a different signal | test folder | Use SDRangel `demodselcal` (in survey) instead |
| hmatuschek/qdmr | GPL-3.0 (gh) | YES | C++ | 377 | active | Codeplug programmer; CTCSS/DCS tables only | none | Nothing |
| portapack-mayhem (`protocols/dcs.cpp`) | GPL-3.0 (gh) | YES | C++ | 5600 | active | DCS code table (mostly the transmit side) | none | Nothing new |
| inogii/dtmf, MarkusThill/DTMFCuda, 0zean/fastgoertzel, AI5GW/CCIR476 | MIT / MIT / GPL-3.0 / GPL-3.0 | — | MATLAB/Py/C++ | 1–9 | mixed | Student DTMF, Goertzel speedups, a CCIR 476 (SITOR) encoder | none | Nothing |
| ribt/dtmf-decoder, Hallicopter/go-dtmf, cocus/c-goertzel, abdullahiisaahmed/DTMF-Decoder, PA2ER/Icom-CTCSS | no licence (gh) | NO | — | 0–331 | mixed | DTMF from recordings, Goertzel, an Arduino CTCSS board | none | Not usable |
| bemasher/rtlcap | AGPL-3.0 | — | Go | 11 | stale | Power squelch for captures | none | Nothing |
| In survey: multimon-ng, SDRTrunk, GopherTrunk, dsd-neo (CTCSS/DCS fixtures), SDR++ `ctcss_squelch.h`, russinnes fsync-mdc1200 | — | — | — | — | — | — | — | in survey |

---

#### dect

Queries: `dect decoder sdr`, `dect rtl-sdr`, `dect sniffer hackrf gnuradio`, `dect rust` (all `site:github.com`).

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Newspicel/sdrmm (dect) | AGPL-3.0 (gh) | YES | Rust | 412 | active | DECT burst, A-field MAC, RFPI identity, capabilities, station tracking, **wideband** (all carriers at once, `dect/wideband.rs`) | generated only (`dect_base_2m304`, `dect_call_2m304`); `dect/tests/air.rs` | **Port** the metadata parts (`burst.rs`, `mac.rs`, `capabilities.rs`, `wideband.rs`) as a Rust cross-check of our `mac.rs`. **`voice.rs` and `bfield.rs` voice excluded** |
| OnAir-SDR (dect) | GPL-3.0-or-later (SPDX) | YES | C++ | 1500 | active | DECT receiver, `docs/DECT.md` | none real | Second reference |
| maximpenner/DECT-NR-Plus-SDR | AGPL-3.0 (gh) | YES | C++ | 35 | active | Full **DECT NR+** (ETSI TS 103 636) PHY/MAC SDR: a different standard from classic DECT | simulation only | A missing decoder (NR+ beacons), L effort, low value (few devices on air) |
| ariel-os/hophop | MIT OR Apache-2.0 (Cargo.toml + README SPDX) | YES | Rust | 13 | active | DECT NR+ through Nordic chips; crates `ts-103-636-numbers`/`-utils` (field decoding) | none | If NR+ is ever added, use its Rust field parsers |
| mfkiwl/DECT-2020 | GPL-3.0 (gh) | YES | C++ | 0 | stale | DECT-2020 library (probably a mirror) | none | Nothing |
| KR0SIV/dedected (fork of LucaBongiorni/dedected) | no licence (gh) | NO | C | 2 | stale | PCMCIA-card DECT sniffer with audio | none | Not usable; voice **excluded** |
| In survey: znuh/re-DECTed (fork vaisala), pavelyazev/gr-dect2 (fork vaisala), soluga/dectmon | — | — | — | — | — | — | — | in survey |

No real DECT recording was found in any repo.

---

#### gsm

Queries: `gsm decoder sdr bcch`, `gsm rtl-sdr`, `gsm receiver sdr system information`, `gsm rust sdr`,
`gsm scanner arfcn cell id sdr`, `gsm cell scanner rust OR go fcch sch` (all `site:github.com`).

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Newspicel/sdrmm (gsm) | AGPL-3.0 (gh) | YES | Rust | 412 | active | **Equaliser** (`gsm/equalizer.rs`), **frequency lists** (`gsm/freq_list.rs`), `rr.rs`, `coding.rs`, `fcch.rs`, `receiver.rs`, `monitor.rs` | `gsm_dcs1800_arfcn725_541k` (from SRLabs `vf_call6`: holds subscriber signalling; use BCCH frames only, never ship) | **Port** `equalizer.rs` (our `gsm.rs:253` has no MLSE) and `freq_list.rs` (our `si.rs:61` is bitmap-0 only). Rust, same licence. **`dedicated.rs` and `identity.rs` excluded** (subscriber data) |
| portapack-mayhem/mayhem-firmware (gsm_rx) | GPL-3.0 (gh) | YES | C++ | 5600 | active | Compact GSM L1–L3 (`firmware/baseband/gsm_l1_l2_l3.cpp`): SCH, Viterbi, **Fire-code handling**, SI3/SI4, MCC/LAC | none | Second source for Fire correction (`cellscan/gsm.rs:210` detects only) |
| OnAir-SDR (gsmr) | GPL-3.0-or-later (SPDX) | YES | C++ | 1500 | active | GSM-R: SI incl. extended SI, **CBCH** | none real | Second reference for SI and CBCH (CBCH is a survey missing decoder) |
| metagrapher/SDR-Dtek (fork of He3556/SDR-Detector) | GPL-3.0 (gh) | YES | JS | 1 | stale | gr-gsm-based scanner UI with fake-base-station hints | none | Idea only (cell anomaly flags) |
| Oros42/IMSI-catcher (forks: Gralien, h0us3c4ll, dspinellis), ninjhacks/gsmevil2, DeanHoma/EasyIMSI | CC0-1.0 / none / none | — | Python/JS | 18–4646 | mixed | Show subscriber IMSIs and SMS | — | **Excluded**: subscriber data |
| E3V3A/icc (fork of santiag0aragon/icc), bastienjalbert/topguw_api, PentHertz/Modmobmap (fork of Synacktiv-contrib), JackHars/GlassSDR | no licence (gh) | NO | — | 1–184 | mixed | IMSI-catcher detector, Java gr-gsm wrapper, phone-based cell map, SDR UI | none | Not usable |
| handymenny/scat (fork of fgsect/scat) | GPL-2.0 (gh) | — | Python | 12 | slow | Phone baseband diagnostic logs, not SDR | none | Nothing |
| ccostes/rtl-sdr-rs | (driver) | — | Rust | — | — | RTL-SDR driver | — | Not a decoder; nothing here |
| In survey: ptrkrysik/gr-gsm (osmocom mirror; forks dholm, gernberg, latebeam), ptrkrysik/test_data, libosmocore | — | — | — | — | — | — | — | in survey |

---

#### cellscan

Queries: `kalibrate gsm ppm`, `lte cell search sdr mib pbch`, `lte cell scanner rtl-sdr`, `lte pss sss rust`,
`rtl-sdr frequency calibration ppm gsm lte`, `lte sniffer mib sib1 decoder python` (all `site:github.com`).

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| JiaoXianjun/rtl-sdr-LTE (fork: sun9git) | MIT (gh + LICENSE) | YES | MATLAB | 129 | stale | PSS/SSS search and PBCH/MIB at 1.92 MS/s from RTL-SDR captures | **Real RTL-SDR captures, 1 s at 1.92 MS/s (≈3.8 MB each)**: `scan-capture/frequency-1850-1880MHz/f1860_s1.92_g0_1s.bin` and `_strong.bin` (1860 MHz, an FDD band-3 carrier), plus TD-LTE at 1890, 2565 and 2585 MHz; longer 10 s and 90 MB files too | **Test data**: our FDD search (`lte.rs`) on the 1860 MHz files. The TD-LTE files are for TDD support later (we are FDD only). Check the sample format first |
| SAMS0N1TE/LakeShark (`components/lakeshark/apps/cell/lte_mib.c`, `lte_sync.c`) | GPL-3.0-or-later (SPDX header) | YES | C | 327 | active | Single-file, heap-free **PBCH/MIB decoder** ("original implementation of TS 36.211 6.6/6.10, 36.212 5.1/5.3.1") | none | **Port** `lte_mib.c`. A passing MIB CRC confirms the cell and removes the 200 Hz ambiguity (`lte.rs:88`), S–M |
| OnAir-SDR (`core/src/cell/`, `nbiot/`, `nr/`, `umts/`) | GPL-3.0-or-later (SPDX in `cell_lte_rx.cpp`) | YES | C++ | 1500 | active | LTE search, MIB, **SI-RNTI only** PCFICH/PDCCH/PDSCH with turbo (`cell_qpp.inc`), ASN.1 SIBs, **PWS (EU-Alert)**, NB-IoT, NR SSB/SIB1, UMTS cell | unit tests only (`tests/cell/*`, SIB6/7/13/14, PWS) | **Port** for the survey's "LTE SIB1/SIB12" missing decoder. It already limits itself to SI-RNTI, which matches our rule. Unverified on air, L |
| portapack-mayhem/mayhem-firmware (lte_rx) | GPL-3.0 (gh) | YES | C++ | 5600 | active | Fixed-point PSS/SSS/PBCH/MIB (`firmware/baseband/lte_dsp.cpp`, `proc_lte_rx.cpp`) | none | Second source for the MIB |
| kit-cel/gr-lte | GPL-3.0 (gh) | YES | C++ | 442 | stale | GNU Radio LTE receiver: PSS/SSS sync, PBCH, MIB unpack, PCFICH | none (thesis PDFs) | Second reference for the MIB |
| viraptor/fm_tune | Apache-2.0 (gh) | YES | C | 44 | active | **Coarse ppm from FM broadcast** pilots (up to about ±1000 ppm), before a fine GSM/LTE fix | none | **Port**, S: our `calibrate.rs` starts with GSM only, and kalibrate's own docs say it needs a rough start for large offsets |
| suttonpd/osld-lib | LGPL-3.0 (gh) | YES | Python | 3 | stale | PSS/SSS only | none | Nothing |
| jpoirier/lte | BSD-3-Clause (gh) | YES | Go | 6 | stale | LTE CRC, turbo encoder and interleaver (encoder side) | unit tests | Nothing now (CRC tables at most) |
| Peco602/LTE-Cell-Scanner-CSI | AGPL-3.0 (COPYING) | YES | C | 47 | stale | LTE-Cell-Scanner plus CSI extraction | none | Nothing new |
| SysSec-KAIST/LTESniffer (fork: amstaddigital), Wooniety/srsLTE-Sniffer (archived) | AGPL-3.0 / none | — | C++/C | 139–2267 | — | User traffic, IMSI catching | — | **Excluded**: subscriber data |
| m4w0lf/MyOwnLTE | no licence | NO | Dockerfile | 4 | slow | Docker setup | none | Nothing |
| Forks: suttonpd/libLTE, agelonch/libLTE, sshei/srsLTE, guyt101z/srsLTE, evilsocket/srsLTE (of srsran/srsRAN_4G); brchiu (of Evrytania/LTE-Cell-Scanner); apnof (of steve-m/kalibrate-rtl) | — | — | — | — | — | — | — | Forks: nothing new |
| In survey: steve-m/kalibrate-rtl, scateu/kalibrate-hackrf, ttsou/kalibrate, Nuand/kalibrate-bladeRF, myriadrf/kalibrate-lms, jpoirier/kal (Go wrapper), Evrytania and JiaoXianjun/LTE-Cell-Scanner, srsRAN_4G, gr-gsm scanner | — | — | — | — | — | — | — | in survey |

Aggregators seen once and ignored: awesome.ecosyste.ms pages, `davidrupprecht/awesome-telco` (and forks
dcorujo, ravens), `vicanso/awesome-rust` and its copies, GitHub topic pages.

---

#### Top finds (not in the survey)

| # | Repo | Why | Effort |
|---|---|---|---|
| 1 | Newspicel/sdrmm (fixtures) | Real off-air captures with expected output for DMR, Cap+, Capacity Max, NXDN48/96, P25 P1/P2, TETRA (3), FLEX (3), dPMR, D-Star, YSF. They are the first real-signal tests for most of `plugins/channels/dmr`, `tetra` and `pager` | S |
| 2 | Newspicel/sdrmm (tetra/coding.rs, burst.rs) | Real TETRA tables in Rust under our own licence, replacing the placeholders that stop us decoding a real cell | M |
| 3 | kchmck/p25.rs | MIT Rust P25 Golay/Hamming/BCH/RS/trellis to replace the tables "written from memory" (`p25.rs:6`), plus P25 data packet (PDU) decoding | S |
| 4 | Newspicel/sdrmm (mdc1200.rs, fleetsync.rs, mpt1327.rs) | The survey's top missing FFSK decoders, already in Rust | M |
| 5 | Newspicel/sdrmm (flex/*) | FLEX long addresses and fragments, tested on real US and P2000 captures (`flex.rs:256` skips long addresses) | M |
| 6 | SAMS0N1TE/LakeShark `lte_mib.c` | One-file PBCH/MIB decoder, GPL-3.0-or-later; confirms LTE cells and removes the 200 Hz ambiguity | S–M |
| 7 | JiaoXianjun/rtl-sdr-LTE | MIT real RTL-SDR LTE captures at our exact 1.92 MS/s rate (FDD 1860 MHz plus TD-LTE) | S |
| 8 | OK-DMR/ok-dmrlib | Check our rate ¾ trellis "from memory" (`fec.rs:527`); add rate 1 data (`dmr.rs:591`) and Hytera/Motorola data PDUs; tests with vectors | S–M |
| 9 | Newspicel/sdrmm (gsm/equalizer.rs, freq_list.rs) | MLSE equaliser and SI2 frequency-list formats in Rust: the two GSM gaps the survey ranks first | M |
| 10 | OnAir-SDR `core/src/cell/` | LTE SIB decoding on SI-RNTI only, incl. PWS/EU-Alert. This is the survey's "LTE SIB1/SIB12" missing decoder (unverified on air) | L |
| 11 | viraptor/fm_tune | Coarse ppm from FM stations before the GSM/LTE fine fix, Apache-2.0 | S |
| 12 | rtl-airband/RTLSDR-Airband `src/ctcss.cpp` + `test_ctcss.cpp` | CTCSS detector used widely on real air, GPL-2.0-or-later, with tests | S |
| 13 | portapack-mayhem/mayhem-firmware | Second sources: FLEX checksums (`proc_flex.cpp`), GSM Fire code (`gsm_l1_l2_l3.cpp`), fixed-point LTE MIB (`lte_dsp.cpp`), TETRA coding (`tetra_rx/`) | M |
| 14 | SAMS0N1TE/LakeShark `bench/fixtures/dmr_reference_vectors.h` | All 256 Golay(20,8) codewords and BPTC/RS LC vectors made with MMDVMHost's encoders: a ready DMR FEC test | S |
| 15 | samuel/go-dsp `dtmf/testdata/*.wav` (+ bert2/DtmfDetection) | MIT DTMF recordings for the first non-synthetic `tones` tests | S |

Also worth a look but outside the top 15: thombles/m17rt (MIT Rust M17 cross-check), scriptjunkie/codec2 (pure Rust
Codec 2), kchmck/imbe.rs (MIT Rust IMBE), itds-consulting/tetra-multiframe-sds (multi-frame SDS),
XTR1984/lrrpdec (LRRP tokens), raidancampbell/gop25 (P25 PDU/SNDCP in Go).

Corrections for the survey: ERMES does have an open decoder (sdrmm `ermes.rs`). vgpastor/SDR-Tetra-Plugin looks
MIT-licensed but is decompiled, so it is not usable. sigidwiki's `NXDN_IQ.zip` and `TETRA_IQ.zip` are CC BY-SA real
recordings (named in sdrmm's fixture metadata) and are a source of test data in their own right.

### GitHub sweep: ism, zwave, wmbus, ble_adv, remote_id, zigbee, lora, aprs

How this was done: `site:github.com` web searches per decoder (queries listed under each heading), every distinct
github.com/<owner>/<repo> collected, then `gh api repos/<o>/<r>` for licence, language, stars, push date, fork/archived.
Where the SPDX id was GPL-2.0, NOASSERTION or empty, the root file list was read (LICENSE/COPYING) and, for GPL-2.0,
one source header. "Maintained": active = pushed within about a year, slow = 1 to 3 years, stale = older.
Repos already assessed in the decoder sections above get "in survey" unless something new turned up.

**Limit hit:** the web-search budget ran out after the lora queries; the aprs queries were run later (see § aprs).

Two large GPL-3.0 multi-mode receivers turned up in several searches and touch most decoders here:
- **CasualArclamp/DecLAB** (Rust, GPL-3.0, active): crates `declab-ism` (rtl_433 device ports **in Rust**, a flex
  decoder, pulse slicers) and `declab-lora` (all-SF/all-BW LoRa receiver, Meshtastic, MeshCore, LoRaWAN header, region
  plans). File headers name their sources (rtl_433 GPL-2.0-or-later, gr-lora_sdr GPL-3.0-or-later).
- **adswill/OnAir-SDR** (C++, GPL-3.0-or-later per SPDX and file headers, active, 1.5k stars): core/src/{ism, ble,
  bletrk, dji, rid, zwave, zigbee, wmbus, lora*, mesh, packet}. There is a separate OnAir tree file in the survey folder,
  so this sweep only names the parts that matter per decoder.

---

#### ism
Queries: `433 MHz decoder weather station`, `433MHz rtl-sdr decoder sensors`, `868 MHz sdr decoder sensors`,
`TPMS decoder rtl-sdr`, `rtl_433 rust`, `OOK 433 decoder rust`, `ISM band sdr decoder weather sensor python`,
`433mhz doorbell remote decoder sdr`, `Oregon Scientific decoder sdr`.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| merbanan/rtl_433 | in survey | yes | C | 8036 | active | in survey | rtl_433_tests | in survey |
| rtl_433 forks: tsia, gdt, spnk0, pekon, borsuk85, mseverin, sunoo, eyesnz, filipkosecek, trapicki, alcadic, MikeWarriner, klattimer | GPL-2.0-or-later (fork of rtl_433) | yes | C | 0–few | mostly stale | nothing beyond upstream | – | nothing new (fork of rtl_433) |
| CasualArclamp/DecLAB | GPL-3.0 (SPDX; device-file headers say "ported from rtl_433 … GPL-2.0-or-later") | yes | Rust | 16 | active | Rust ports of rtl_433: bresser_5in1/6in1/7in1, lacrosse_tx35 (IT+), lacrosse_tx141x, fineoffset + fineoffset_wh1080, ambientweather_wh31e, oregon_scientific, prologue, rubicson, nexus, thermopro_tx2, acurite, current_cost, efergy_e2_classic, honeywell, interlogix, ERT SCM/IDM, 6 TPMS; `flex.rs` (user-defined decoder); `generic_remote.rs` | `examples/filetest.rs`, `ism_make.rs` (synthetic generator) | **Port**: crates/declab-ism/src/devices/{bresser_*, lacrosse_tx35, fineoffset*, ambientweather_wh31e, oregon_scientific, prologue, rubicson, lacrosse_tx141x}.rs and flex.rs. Already Rust, so these are the cheapest route to survey ranks 1–2. Check generic_remote.rs shows fixed codes only |
| adswill/OnAir-SDR | GPL-3.0-or-later (SPDX + file headers) | yes | C++ | 1500 | active | ism_dec_{weather, davis, energy, iohome, somfy, tpms, iot, more}.cpp, ism_sigfox.cpp, an OOK scatter classifier (ism_classify); also ism_dec_keeloq/secplus | – (C++ unit tests in tests/) | **Idea + port**: Davis (Vantage, 868/915 FSK), io-homecontrol header, Sigfox uplink. The keeloq/secplus files handle rolling codes: **excluded** |
| matthias-bs/BresserWeatherSensorReceiver | MIT (SPDX) | yes | C++ | 192 | active | Bresser 5/6/7-in-1, lightning, leak, soil, PM2.5/PM10 (7-in-1 air quality) in src/WeatherSensorDecoders.cpp; rain and lightning counter handling (RainGauge.cpp, Lightning.cpp) | hw_test notes only | **Port/cross-check** (MIT): second source next to DecLAB for the Bresser field layouts; borrow the rain-counter rollover logic |
| matthewwall/weewx-sdr | GPL-3.0 (SPDX) | yes | Python | 138 | slow | parses rtl_433 JSON into weather fields | – | nothing new |
| skaringa/weather-sdr-decode | none (no LICENSE at root) | no | Python | 18 | slow | ELV / Mebus sensors via rtl_fm | – | not usable (no licence) |
| BrucesHobbies/sdrWeatherStn | GPL-3.0 (SPDX) | yes | Python | 1 | stale | wraps rtl_433 | – | nothing new |
| jimstudt/ook-decoder (vinnyspb fork) | MIT (SPDX) | yes | C | 154 | stale | OOK pulse finder; acurite, nexa, oregonsci, wh1080, ws2300 | samples/samp1.dat, samp2.dat (MIT) | idea only (all in rtl_433) |
| bkerler/OregonDecoder | GPL-2.0 (LICENSE GPL v2; OregonDecoder.py has no header, no "or later") | no (code) | Python | 30 | stale | Oregon v1/v2 GNU Radio decoder | samples/oregonV1.wav, oregonV2.wav (real sensors) | **test data** (local only, never bundled); code not usable |
| kevinmehall/rtlsdr-433m-sensor | none | no | Python | 186 | stale | Oregon v1 | – | not usable |
| 1000io/OregonPi (ghubcoder/OregonPico fork); Cactusbone/ookDecoder (fork of phardy/WeatherStation, MIT) | none / MIT | no / yes | C++ / C | 32 / 13 | stale | Oregon v2/v3 on a Pi / Arduino | – | nothing new (rtl_433 oregon_scientific.c covers it) |
| jboone/gr-tpms | GPL-3.0-or-later (LICENSE file is GPL-2.0 but lib/*.cc and python/*.py headers say "version 3, or … any later") | yes | C++/Python | 188 | stale | TPMS burst detector, ASK/FSK demod, CRC search over unknown sensors (python/packet_check.py) | – | idea only (burst detector; decoders already from rtl_433) |
| jboone/tpms | none (archived) | no | Python | 373 | stale | TPMS visualisation | – | not usable |
| cpoore1/gr-tpms_poore | MIT (SPDX) | yes | Python | 6 | slow | GNU Radio 3.10 port of gr-tpms | – | nothing new |
| xnk/pacific-tpms | GPL-3.0 (SPDX) | yes | Python | 33 | stale | Pacific PMV-107J (Toyota) decode; also an encoder | – | nothing new (rtl_433 tpms_pmv107j); the encoder is TX: excluded |
| swoboda1337/acurite-esphome | none | no | C++ | 35 | active | AcuRite on ESPHome | – | not usable |
| anarsoul/esp-rf-ook, esp-rf-ook2 | MIT (SPDX) | yes | Rust | 1 / 0 | active (first archived) | Nexus-TH on ESP32, no_std Rust | – | nothing new (we decode Nexus) |
| annie444/ask433 | none | no | Rust | 2 | slow | ASK modem driver for FS1000A-type modules | – | not usable |
| dgomes/homeGW (+ forks spdi, chinswain) | none | no | C++ | 61 | stale | Prologue/Nexus on Arduino | – | not usable |
| bkenobi/ookDecoder, practicalarduino/WeatherStationReceiver, fphammerle/tchibo-287717-weather-station-signal, tim0s/thermos, axlan/sainlogic-sdr | none (no LICENSE at root) | no | C++/Python | 1–66 | stale | single-station write-ups (Acurite 5n1, La Crosse, Tchibo, Sainlogic) | – | not usable (facts may be read) |
| u1f35c/digoo-1w | GPL-3.0 (SPDX) | yes | C | 0 | stale | Digoo DG-R8H on ATtiny | – | nothing new |
| strigeus/sparsnas_decoder (tubalainen fork, archived) | none | no | C++ | 66 | stale | IKEA Sparsnäs | – | not usable; rtl_433 ikea_sparsnas.c instead |
| jhaines0/HoneywellSecurity (securityguy/Honeywell5800 fork) | Apache-2.0 (SPDX) | yes | C++ | 17 | stale | Honeywell 5800 (345 MHz, US) | – | nothing new (rtl_433 honeywell.c) |
| Jbrimbelibap/io868 (fork of kripthor/io433), joneavila/replay-attack, astoeckel/wireless_doorbell | – | – | – | – | – | capture-and-replay / transmitter | – | **excluded** (transmit / replay) |
| sdebby/RC_433_sig_analyze | MIT (SPDX) | yes | – | 18 | stale | URH walkthrough, tagged rolling-codes | – | **excluded** (rolling codes) |
| jopohl/urh | in survey | yes | Python | 12649 | active | – | – | in survey |
| DL2MF/OpenWXSDR | NOASSERTION | – | Python | 42 | active | radiosondes, not ISM | – | off-topic (sonde) |

Also seen: gr-tpms author's FISSURE lesson; electroniccats RFSAM tool index (link list). No Rust port of rtl_433 exists
apart from DecLAB's crate.

---

#### zwave
Queries: `z-wave sdr decoder`, `zwave rtl-sdr sniffer`, `z-wave rust`, `G.9959 zwave gnuradio`.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| zwave-js/zwave-js, Z-Wave-Alliance/* | in survey | yes | – | – | active | – | – | in survey |
| baol/waving-z | in survey (fork of rtl-zwave) | yes | C++ | 35 | stale | – | – | in survey |
| andersesbensen/rtl-zwave | BSD-3-Clause (SPDX) | yes | C++ | 65 | stale | original R1/R2/R3 demod, pcap out to Wireshark | – | nothing new |
| tridentiot/zniff-rs | MIT + BSD-3-Clause (REUSE: LICENSES/MIT.txt, BSD-3-Clause.txt, per-file .license) | yes | Rust | 8 | active | ZLF reader **and writer** (crates/core/src/zlf), Silicon Labs PTI parser, CC decoder driven by a zwave.xml command-class definition, frame definitions XML, region codes incl. **EU Long Range 1/2** and US LR (pti/speed.rs) | crates/core/tests/fixtures/pti-800.zlf + pti-800.oracle.txt (expected decode) | **Port**: zlf/writer.rs (export .zlf for Zniffer/zwave-js), and check zwave_cc.rs against zwave.xml + the oracle file. Region codes confirm an EU LR region exists |
| AlCalzone/zwave-rs | MIT (SPDX) | yes | Rust | 3 | active | controller driver over the serial API (zwave-js author) | – | idea only (CC serialisation, not checked file by file) |
| Roba1993/rzw | MIT (SPDX) | yes | Rust | 38 | stale | USB-stick controller | – | nothing new |
| OpenZWave/open-zwave | LGPL-3.0 (SPDX) | yes | C++ | 1056 | slow | device config DB (XML, manufacturer/product → name, parameters) | – | data only, download on request; zwave-js DB is newer |
| cpoore1/gr-zwave_poore | MIT (SPDX) | yes | Python | 5 | stale | GNU Radio Z-Wave (FISSURE) | – | nothing new |
| cureHsu/EZ-Wave (forks aidinski, scriptingxss, selfighter) | none | no | Python | 86 | stale | Z-Wave evaluation and injection on HackRF/B210 | – | not usable (no licence; injection is TX: excluded) |
| BastilleResearch/scapy-radio | none | no | Python | 90 | stale | scapy Z-Wave layer | – | not usable |
| maros/RaZBerry (fork of yepher/RaZBerry) | none | no | Perl | 0 | stale | notes | – | nothing new |
| gefa/gr-zwave | – (404) | – | – | – | – | OOT template only | – | gone |
| adswill/OnAir-SDR | GPL-3.0-or-later | yes | C++ | 1500 | active | zwave_rx/proto + "homenet_health" | – | idea only |

---

#### wmbus
Queries: `wireless m-bus decoder`, `wmbus rtl-sdr`, `wmbus sdr receiver T1 C1`, `wmbus rust`,
`OMS wireless mbus parser meter telegram`.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| wmbusmeters/wmbusmeters (+ forks wochen, ovettel, KrzysztofHajdamowicz) | in survey | yes | C++ | – | active | – | – | in survey (forks: nothing new) |
| xaelsouth/rtl-wmbus (weetmuts fork) | in survey | yes | C | 288 | active | – | samples/ | in survey |
| maebli/m-bus-parser | MIT (SPDX) | yes | Rust (GitHub says Lean: proofs in verification/) | 26 | active | wired + wireless link layer, EN 13757-3 records, `m-bus-oms-rules` and `m-bus-manufacturer` crates, AES mode 5/7, WASM/CLI | tests/rscada/test-frames (219), error-frames (30), unsupported-frames, verification/ sets | **Test data + port**: run records.rs over its frames (Rust, MIT); read m-bus-manufacturer for maker-specific fields |
| cB-Sigma/mbus | Apache-2.0 (SPDX) | yes | Go | 0 | active | ELL, AFL, TPL, security modes 5/7/13, OMS Annex N (omsannexn_test.go), SITP | *_test.go with OMS Annex N vectors | **Test data**: the OMS Annex N vectors check our AES-mode code paths (S) |
| i12bp8/wmbuster | GPL-3.0 (SPDX) | yes | C | 171 | active | Flipper Zero listener T1/C1/S1; per-maker drivers: Techem (compact5, FHKV HCA, MK Radio 3a, water, smoke, vario), Qundis HCA compact, Kamstrup, Apator, Sontex, Zenner, Engelmann, Sensus, Itron, Elster, Landis+Gyr, Maddalena, Diehl/IZAR | – | **Port** (compact C) the Techem/Qundis compact payload decoders as a smaller source than wmbusmeters. drivers/europe/diehl/izar.c: **excluded** (maker-wide key) |
| i12bp8/wmbuster-ADV | none | no | C++ | 22 | active | Cardputer variant | – | not usable |
| rmja/wmbus | MIT OR Apache-2.0 (Cargo.toml) | yes | Rust | 1 | slow | wM-Bus stack in Rust (radio-chip side), tests/ | tests/ | idea only |
| ISFH/ioBroker.wmbus | GPL-2.0-only (LICENSE GPL v2; lib/wmbus_decoder.js header "GPL2", no "or later") | no | JS | 12 | slow | Techem decoder (lib/tch-decoder.js) | – | not usable |
| KuguHome/openhab-binding-wmbus | EPL-1.0 (SPDX) | no | Java | 22 | active | OMS + Techem | – | not usable (EPL not on list) |
| qvest-digital/jmbus | none at root | no | Java | 2 | slow | wired + wireless, mode 7 | – | not usable as is |
| hn/esphome-mbus | none | no | C++ | 13 | active | C1-B/T1 on CC1101, DIF/VIF dump | synthetic vectors | not usable |
| gewv-tu-dresden/pyWirelessMbus | MIT (SPDX) | yes | Python | 4 | stale | iM871A stick decoding | – | nothing new |
| tobiasrask/wmbus-client | MIT (SPDX) | yes | JS | 30 | stale | telegram parser with user AES key | – | nothing new |
| prein2/pyMeterBus (fork of ganehag/pyMeterBus), Zeppelin500/MBusinoLib | BSD-3 / GPL-3.0 | yes | Python / C++ | 0 / 31 | stale / active | wired M-Bus only | – | nothing new |
| agprimatic/rtlamr | fork of bemasher/rtlamr (in survey) | – | Go | – | – | – | – | in survey |
| adswill/OnAir-SDR | GPL-3.0-or-later | yes | C++ | 1500 | active | wmbus_rx/proto, leak and trend views | – | idea only (UI: per-meter trend, leak flag) |

Also seen: pmwpmw/rtl-wmbus and pmwpmw/wmbusmeters (Codeberg, not GitHub), wireless-mbus-parser (npm only).

---

#### ble_adv
Queries: `BLE advertising decoder sdr`, `bluetooth low energy hackrf sniffer receiver`,
`BLE sensor advertisement parser thermometer`, `BLE advertisement parser rust sensors`, `btle sdr gnuradio bluetooth le`,
`ruuvi tag advertisement decoder`.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Bluetooth-Devices/*, pvvx/ATC_MiThermometer, AirGuard, continuity, JiaoXianjun/BTLE, nccgroup/Sniffle, mikeryan/ice9, libbtbb | in survey | – | – | – | – | – | – | in survey |
| forks: bkerler/BTLE, jayef0/BTLE (of JiaoXianjun/BTLE); bkerler/Sniffle, mdxs/Sniffle; Ernst79/bthome-ble; mbyzhang/bleparser (of rpeyron); N1tan/ioBroker.ble; wenij/btlejack | as upstream | – | – | – | – | – | – | nothing new (forks) |
| custom-components/ble_monitor | MIT (SPDX) | yes | Python | 2259 | active | 55 parser modules in ble_parser/: Xiaomi, Qingping, Govee, Inkbird, ThermoPro, SwitchBot, Ruuvi, BlueMaestro, SensorPush, Sensirion, Mikrotik, Teltonika, Tilt, Oral-B, Kegtron, Moat, Jaalee, Hörmann, **Michelin BLE TPMS**, iBeacon/AltBeacon/Eddystone-TLM, BTHome | test/ (58 files of raw adverts → values) | **Port**: the widest MIT model table; tests are ready vectors. MiBeacon/BTHome encrypted only with the user's bindkey; get_beacon_key.py (cloud login) skip |
| Ernst79/bleparser | MIT (SPDX) | yes | Python | 41 | active | the same parser as a standalone package | tests | same as ble_monitor (choose one) |
| alsuren/mijia-homie (`btsensor` crate) | MIT OR Apache-2.0 (LICENSE says dual; SPDX NOASSERTION) | yes | Rust | 70 | active | BTHome v1/v2 (unencrypted), atc1441 and pvvx formats in Rust (btsensor/src) | unit tests | **Port** (S): Rust, drop-in for BTHome + ATC/pvvx |
| ttu/ruuvitag-sensor | MIT (SPDX) | yes | Python | 210 | active | Ruuvi data formats 3, 5 and newer, Eddystone-URL | tests | **Port** Ruuvi decoding (S) (or take ble_monitor's ruuvitag.py) |
| peterhellberg/ruuvitag, LassiHeikkila/go-ruuvi, graipher/bluewalker, frawau/aioblescan, oh2th-stacks/ruuvigw_mqtt_decode | MIT / BSD-3 / BSD-2 / MIT / MIT (SPDX) | yes | Go/Python/Perl | 0–126 | mixed | Ruuvi RAWv1/v2 | small tests | nothing new beyond ttu/ruuvitag-sensor |
| ruuvi/ruuvi-sensor-protocols | none (archived) | no | docs | 49 | stale | format spec | – | facts only |
| reelyactive/advlib (+ advlib-ble) | MIT (SPDX) | yes | JS | 111 | active / slow | protocol-agnostic advert → JSON, manufacturer and service-data libraries | test/unit | idea only (structure) |
| tessel/bleadvertise | Apache-2.0 (SPDX) | yes | JS | 14 | stale | AD structure parser | – | nothing new |
| matthias-bs/ATC_MiThermometer | MIT (SPDX) | yes | C++ | 14 | active | ATC format client | – | nothing new (pvvx in survey) |
| omriiluz/NRF24-BTLE-Decoder | MIT (SPDX) | yes | C | 342 | stale | RTL-SDR BLE adverts on ch 38 + nRF24L01 Enhanced ShockBurst | – | idea only (ESB presence; keystroke capture would be a privacy no-go) |
| jocover/BLESDR | GPL-3.0 (SPDX) | yes | C++ | 60 | stale | IQ → BLE packets (LimeSDR) | – | nothing new |
| virtualabs/btlejack | MIT (SPDX) | yes | Python | 2127 | slow | micro:bit sniffing, connection hijack/jam | – | **excluded** (hijack/jam = TX) |
| greatscottgadgets/gr-bluetooth | GPL-2.0-or-later (LICENSE GPL v2; lib/multi_LAP_impl.cc "version 2, or … any later") | yes | C++ | 218 | archived | BR classic baseband | – | see survey's BT Classic row |
| migraine-sudo/BTLE-R, DesignSparkRS/sdr-ble-demo | none | no | Python / C++ | 28 / 65 | stale | HackRF BLE kit / Pothos demo | – | not usable |
| drtyhlpr/ble_dump, tim-raphael/ble_adv_parser | – (404) | – | – | – | – | – | – | gone |
| adswill/OnAir-SDR | GPL-3.0-or-later | yes | C++ | 1500 | active | ble_rx/proto/tel + "bletrk" (tracker book, live) and tests/ble/test_ble_sensors.cpp | C++ tests | idea; compare its tracker rules with classify.rs |

Also seen: the `ruuvi-decoders` Rust crate (repo not located), eried/portapack-mayhem BLE RX (wiki page).

---

#### remote_id
Queries: `drone remote id decoder sdr`, `opendroneid receiver`, `DJI DroneID decoder hackrf`, `remote id rust drone`,
`remote id sniffer esp32 wifi bluetooth drone`, `ocusync droneid antsdr`.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| opendroneid/opendroneid-core-c, opendroneid/receiver-android, RUB-SysSec/DroneSecurity, proto17/dji_droneid | in survey | yes | – | – | – | – | – | in survey |
| forks: zingdrones/ and cedric-papon/opendroneid-core-c; lgoix/DroneSecurity; DroneDefence/dji_droneid_antsdr (fork of proto17; aims to craft frames) | as upstream | – | – | – | – | – | – | nothing new; frame crafting is TX: excluded |
| Mattbusel/remoteid (the `remoteid` crate) | MIT (SPDX) | yes | Rust | 1 | active | ASTM F3411-22a / EN 4709-002 decode, **DRIP authentication and signature checks** (drip.rs, auth.rs), **DJI DroneID payload decode** (dji.rs), French beacon format (france.rs), Wi-Fi/BLE framing, tracker, spoof/"trust" scoring, pcap replay tool | tests/data: c_reference_messages.jsonl + c_reference_packs.jsonl (from opendroneid, Apache-2.0 notice included), dji_droneid_payloads.txt, odid_* pcaps, spoof/ pcaps | **Port** (Rust, MIT): drip.rs/auth.rs (we lack auth checks), france.rs, dji.rs (payload part of the planned opt-in DJI decoder); use the C-reference JSONL as test vectors. Young (1 star): verify against the C library |
| opendroneid/wireshark-dissector | Apache-2.0 (SPDX) | yes | Lua | 116 | active | dissector | **odid_wifi_sample.pcap (NAN), odid_wifi_bcn_sample.pcap (beacon), odid_bt5_lr_sample.pcapng (BT5 long range)** | **Test data** (S): first real frames for the Wi-Fi beacon/NAN paths and an extended-advert sample |
| cyber-defence-campus/RemoteIDReceiver | MIT (SPDX) | yes | Python | 320 | active | ASD-STAN parser + **DJI Wi-Fi DroneID** vendor-IE parser (backend/dronesniffer/parse/dji), spoofing detection | resources/wifi: parrot_anafi4_real.pcapng (real), Mavic/Anafi spoofed pcaps; resources/lte: mavic_air_2, mini2_sm (raw captures, format not checked) | **Port** parse/dji (adapters/wifi only names DJI by MAC OUI today) and use parrot_anafi4_real.pcapng as a test |
| anarkiwi/samples2djidroneid | Apache-2.0 (SPDX) | yes | Python | 38 | active | batch harness around the DroneSecurity decoder for IQ files at 15.36/30.72 MS/s | – (one PNG) | idea only |
| sxjack/unix_rid_capture | MIT (file header + SPDX) | yes | C | 74 | stale | Linux Wi-Fi beacon/NAN + nRF BT5 coded-PHY sniffer, verify.c (auth messages, experimental), GPX export | – | idea only (auth and GPX) |
| jnnks/remote-id | GPL-3.0 (SPDX) | yes | Rust | 0 | active | F3411-22a in Rust | – | nothing new (cross-check only) |
| PeterJBurke/RID | MIT (SPDX) | yes | C | 84 | slow | ESP32 receiver | – | nothing new |
| colonelpanichacks/drone-mesh-mapper (fork of JimZGChow/wifi-rid-to-mesh, none) | MIT (fork) | yes | Python | 252 | active | forwards RID detections over Meshtastic | – | nothing new |
| alphafox02/antsdr_dji_droneid | none (archived) | no | Python | 128 | active | AntSDR E200 DroneID firmware | – | not usable |
| lukeswitz/AntiHunter | PolyForm Shield (LICENSE.md) | no | C++ | 758 | active | multi-sensor detection incl. RID | – | not usable |
| ArduPilot/ArduRemoteID, colonelpanichacks/oui-spy, flyandi/SquidRID | – | – | – | – | – | RID transmitters / spoofers | – | **excluded** (transmit) |
| opendroneid/specs | none | no | docs | 45 | stale | spec text | – | facts only |
| dronetag/drone-scanner | – (404) | – | – | – | – | – | – | gone |
| adswill/OnAir-SDR | GPL-3.0-or-later | yes | C++ | 1500 | active | rid_rx/proto/alerts + dji_dsp/dji_rx (DJI DroneID over SDR) | – | idea; second reference for DJI next to DroneSecurity |

Also seen: Drone-Lab vulnerability write-ups (not decoders).

---

#### zigbee
Queries: `zigbee 802.15.4 sdr decoder`, `ieee 802.15.4 hackrf receiver o-qpsk`, `zigbee sniffer sdr gnuradio`,
`802.15.4 zigbee rust parser`, `thread 6lowpan sniffer sdr matter`.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| bastibl/gr-ieee802-15-4 (forks JuanCarlosGomez93, linecode), riverloopsec/killerbee, wireshark, zigbee-herdsman, zigpy, openthread | in survey | – | – | – | – | – | – | in survey (forks: nothing new) |
| zigbee-rs/zigbee-rs | Apache-2.0 (SPDX) | yes | Rust | 113 | active | Zigbee stack in Rust: NWK, APS, ZDO/ZDP, **ZCL with 25 cluster modules** and typed attributes (zigbee-cluster-library/src) | unit tests | **Port** the ZCL cluster/attribute tables (Rust, Apache); easier than herdsman (TS). Security code only with a user-entered network key |
| dot15d4-rs/dot15d4 | Apache-2.0 (SPDX) | yes | Rust | 11 | active | 802.15.4 frame parse/emit incl. header and payload IEs | tests | port the IE parsing if needed (S) |
| rust-iot/rust-ieee802.15.4 | 0BSD (SPDX) | yes | Rust | 51 | active | MAC frame parse/emit | tests | cross-check only |
| courk/rf4ce-tools | MIT (SPDX) | yes | Python | 15 | active | Zigbee RF4CE (TV/set-top remotes) sniffer on HackRF/Pluto; pairing sniffer derives the link key from a captured pairing | – | idea: name RF4CE frames (S). Key derivation from captured pairing: **excluded** |
| MountainLogic/GnuRadio-Wireshark-Example | MIT (SPDX) | yes | Python | 18 | stale | 802.15.4 → Wireshark via RFtap | – | idea only (RFtap/pcap export) |
| project-chip/matter-dissector | BSD-3-Clause (SPDX) | yes | C++ | 51 | slow | Matter message dissector | – | idea only (Matter presence) |
| rezeusor/killerbee, joswr1ght/killerbee | BSD-3-Clause | yes | Python | 5 | stale | old copies of killerbee | – | nothing new |
| ErkSponge/Sniffer_802.15.4_SONOFF_USB_Dongle_Plus_E | MIT (LICENSE text) | yes | C | 29 | active | dongle sniffer firmware | – | nothing for SDR |
| ElectronicCats/CatSniffer (forks pwnlabmx, dragorn) | NOASSERTION | – | Python | 976 | active | multiband sniffer board | – | nothing for SDR (licence not checked further) |
| osresearch/ZbPy, JayKickliter/sdr-ieee802_15_4, Frans-Willem/ZigbeeRadioBridge, JackHars/GlassSDR | none | no | – | 0–52 | stale / active | MicroPython parser, empty C RX, CC2531 firmware, web SDR | – | not usable |
| SPLICE-project/matter-testbed | NOASSERTION | – | Python | 0 | slow | capture testbed | – | nothing new |
| iamckn-sdr/radiobit (fork of virtualabs/radiobit) | – | – | C | 0 | stale | micro:bit radio | – | nothing new |
| msfu101/sdr-examples | – (404) | – | – | – | – | – | – | gone |
| adswill/OnAir-SDR | GPL-3.0-or-later | yes | C++ | 1500 | active | zigbee_rx/proto + zigbee_pcap.h (pcap export) | – | idea (pcap export) |

Also seen: Slayingripper IoT RF notes (docs only). No SDR-based Thread/Matter sniffer exists on GitHub.

---

#### lora
Queries: `lora sdr decoder`, `lora rtl-sdr receiver`, `meshtastic sdr decoder`, `lora rust demodulator sdr`,
`lorawan sdr sniffer`, `meshcore packet decoder`, `lora aprs decoder sdr`.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| tapparelj/gr-lora_sdr, rpp0/gr-lora, jkadbear/LoRaPHY, meshtastic/*, meshcore-dev/MeshCore, lora-packet, lorawan-stack, LoRaMac-node, richonguzman/*, Reticulum | in survey | – | – | – | – | – | – | in survey |
| forks: ThenTech/gr-lora (= Wosser1sProductions), oyange/gr-lora (of rpp0); gongmz/gr-lora_sdr (of tapparelj) | GPL-3.0 | yes | C++ | 0 | stale | – | – | nothing new |
| CasualArclamp/DecLAB (`declab-lora`) | GPL-3.0 (SPDX; codec.rs header "ported from gr-lora_sdr (GPL-3.0-or-later)") | yes | Rust | 16 | active | receiver.rs: one channel split into ten bandwidth branches (7.8–500 kHz) with **SF7–12 watched at once**, so presets are found by themselves; region.rs: LoRaWAN Regional Parameters channel plans + Meshtastic regions; Meshtastic protobuf payloads; MeshCore; LoRaWAN MHDR; sim.rs modulator | examples/filetest.rs, lora_sweep.rs, sim | **Port** receiver.rs multi-SF/BW detection: this is the survey's open "LoRaWAN needs multi-SF detection (L)". The built-in Meshtastic default public key: **excluded** (publicly known key) |
| adswill/OnAir-SDR | GPL-3.0-or-later | yes | C++ | 1500 | active | loraraw (BW/SF survey, lab), **lorasat** (LoRa satellite presets, each with a confidence level, sourced from operators/TinyGS/SatNOGS), lorawan (plan, **LoRaWAN FSK** 50 kbps, crypto), mesh (Meshtastic + MeshCore, channel URL import, census, coverage) | tests/app/test_lora_modes.cpp | **Port** the lorasat preset list (data written by them, GPL-3.0) and LoRaWAN FSK. mesh_tx/meshcore_tx are TX: excluded |
| alphafox02/meshtastic-sniffer | GPL-3.0-or-later (LICENSE text "version 3 … or any later") | yes | C | 181 | active | wideband channelised RX (one decoder per Meshtastic slot), multi-station fusion | **tests/fixtures/lora_stages/** (input → whitening → header → CRC → Hamming → interleaver → Gray, plus fixture.json) | **Test data** (S): stage vectors for our LoRa codec. The `recover/` tool (offline PSK recovery with wordlists/hashcat) and default-key use: **excluded** |
| gretel/chirpmunk-rs | GPL-3.0 (SPDX) | yes | Rust | 3 | active | LoRa PHY TX/RX and wideband scanner on FutureSDR, DSP from gr-lora_sdr; "research prototype" | crate tests | idea; a Rust reference for soft decoding/wideband scan once it settles |
| lora-rs/lora-rs | MIT (SPDX) | yes | Rust | 491 | active | `lorawan-encoding` crate: PHYPayload, MHDR/FHDR/FOpts, MAC commands, join frames | crate tests | **Port or depend** (S): LoRaWAN header parsing in Rust (hash DevAddr/DevEUI) |
| michaelhart/meshcore-decoder | MIT (SPDX) | yes | TypeScript | 60 | active | all MeshCore payload types (12 decoders: trace, path, request/response, multipart, group data, …), advert signature verification, region transport | tests/*.test.ts (trace, signature, multipart, malformed input, key derivation) | **Port** the payload decoders we only name, and use its tests as vectors (S–M). Decrypt only with user keys; the built-in Public channel key: excluded |
| chrisdavis2110/meshcore-decoder-py | MIT (SPDX) | yes | Python | 9 | active | Python port of the above | – | nothing new |
| meshrunner-dev/meshcore-go | MIT (SPDX) | yes | Go | 1 | active | independent MeshCore impl, advert signature check | tests | second reference |
| Kpa-clawbot/CoreScope | GPL-3.0 (SPDX) | yes | JS/Go | 241 | active | MQTT-fed MeshCore analyser, Go decoder, node fixtures | proto/testdata/node-fixtures | idea only |
| persistentcache/GHOSTWIRE | PolyForm Noncommercial (LICENSE) | no | Python | 77 | active | wideband Meshtastic/LoRaWAN/MeshCore | – | not usable |
| IOActive/laf | BSD-3-Clause (SPDX) | yes | Python | 186 | stale | LoRaWAN parse/craft plus key cracking | – | parser idea only; crafting/cracking **excluded** |
| helium/lorawan-sniffer | Apache-2.0 (SPDX) | yes | Rust | 24 | archived | parses Semtech UDP forwarder traffic | – | nothing for the PHY |
| alpov/lorawan-sniffer | none | no | MATLAB | 6 | stale | gateway-based sniffer | – | not usable |
| henrythasler/sdr | MIT (SPDX) | yes | Python | 31 | slow | LoRa experiments collection | – | nothing new |
| lora-aprs/APRS-Decoder-Lib | MIT (SPDX) | yes | C++ | 13 | archived | APRS text parser for LoRa APRS | – | nothing new |
| sh123/esp32_loraprs | GPL-3.0 (SPDX) | yes | C++ | 287 | active | LoRa APRS KISS modem/iGate firmware, its LoRa presets | – | idea (preset list) |
| cfr34k/t-echo-lora-aprs | MIT except main.c (COPYING) | partly | C | 45 | slow | LoRa APRS tracker firmware | – | nothing new |

Also seen: Meshtastic_SDR (GitLab, not GitHub), rxx_lora and LoRAttack (repos not located from these results).

---

#### aprs
Queries: `APRS AX.25 decoder sdr`, `aprs afsk 1200 demodulator rtl-sdr rust`, `aprs packet decoder python sdr` (run
once the search budget refilled), plus the survey projects and repos that came up in other searches.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| wb2osz/direwolf | in survey (GPL-2.0-or-later headers) | yes | C | 2109 | active | – | – | in survey |
| schuyler/direwolf | fork of direwolf | – | C | 0 | stale | – | – | nothing new |
| EliasOenal/multimon-ng, thombles/ax25-rs, sdroxide, aprs-rs, aprs-deviceid | in survey | – | – | – | active | – | – | in survey |
| adswill/OnAir-SDR (core/src/packet) | GPL-3.0-or-later (SPDX + file headers) | yes | C++ | 1500 | active | packet_demod: 1200 AFSK and a **G3RUH 9600 direct FSK slicer**, extra narrow discriminator per framing, AFC; packet_fec: **FX.25 and IL2P** on the same demodulator (FX.25 layout checked against Dire Wolf, IL2P against the v0.6 draft); aprs_telemetry, packet_beacons, afsk_advice | C++ tests | **Port** (GPL-3.0-or-later, so no Dire Wolf licence question): packet_fec (FX.25 + IL2P) and the 9600 slicer. M |
| lora-aprs/APRS-Decoder-Lib, sh123/esp32_loraprs | see lora | – | – | – | – | – | – | see lora |
| handiko/gr-APRS | GPL-3.0 (API) | yes | Python | 41 | active | GNU Radio APRS receiver | **`WAV/aprs.wav` (19 MB) and `WAV/aprs_random.wav` (10 MB), real APRS audio** | Golden test for the APRS decoder |
| chrissnell/graywolf | GPL-2.0 (API; LICENSE file only, no "or later" and no file headers) | no | Go + Rust | 246 | active | A Rust port of Dire Wolf's AFSK demodulator, multi-slicer, FX.25 and IL2P | `fx25/tests.rs` | Licence unclear: read Dire Wolf (GPL-2.0-or-later) itself instead |
| MattCheramie/GopherTrunk | Apache-2.0 (API) | yes | Go | 189 | active | AX.25 frame parser and APRS info-field decoder | – | nothing new |
| cceremuga/ionosphere | MIT (API) | yes | Go | 58 | stale | rtl_fm + multimon-ng pipeline, APRS-IS upload | – | nothing new |
| mobilinkd/afsk-demodulator | MIT (API) | yes | Jupyter | 31 | stale | A correlator AFSK 1200 demodulator explained step by step | – | Reference for a second slicer |
| dl1ksv/gr-ax25, tkuester/gr-bruninga, ast/afsk, nsnw/aprspy, rossengeorgiev/aprs-python, csete/qtmm | GPL-3.0; none; MIT; MIT; GPL-2.0; GPL-2.0 (archived) | – | – | – | – | AX.25/APRS parsers and AFSK demodulators | – | nothing new |

---

#### Top finds
The 15 repos most worth acting on that are **not** in the decoder sections above.

| # | Repo | Licence | What to take | For | Effort |
|---|---|---|---|---|---|
| 1 | CasualArclamp/DecLAB | GPL-3.0 | Rust ports of rtl_433's Bresser 5/6/7-in-1, LaCrosse TX35/TX141x, Fine Offset/WH1080/WH31E, Oregon, Prologue, Rubicson + flex decoder (crates/declab-ism/src/devices) | ism | M (S per device) |
| 2 | CasualArclamp/DecLAB | GPL-3.0 | all-SF, all-BW LoRa detection (crates/declab-lora/src/receiver.rs) + LoRaWAN region plans (region.rs) | lora | M |
| 3 | adswill/OnAir-SDR | GPL-3.0-or-later | FX.25 + IL2P + G3RUH 9600 (core/src/packet) | aprs | M |
| 4 | Mattbusel/remoteid | MIT | Rust DRIP auth/signature checks, French format, DJI DroneID payload decode, C-reference JSONL vectors and pcaps | remote_id | S–M |
| 5 | opendroneid/wireshark-dissector | Apache-2.0 | real Wi-Fi NAN, Wi-Fi beacon and BT5 long-range Remote ID captures | remote_id | S |
| 6 | cyber-defence-campus/RemoteIDReceiver | MIT | DJI Wi-Fi DroneID vendor-IE parser + a real Parrot Anafi pcap | remote_id | S |
| 7 | custom-components/ble_monitor | MIT | 55 BLE sensor parsers (incl. Michelin BLE TPMS, Govee, Inkbird, SwitchBot, Ruuvi) + 58 test files | ble_adv | M |
| 8 | alsuren/mijia-homie (btsensor) | MIT/Apache-2.0 | BTHome v1/v2 + ATC/pvvx decoding already in Rust | ble_adv | S |
| 9 | zigbee-rs/zigbee-rs | Apache-2.0 | ZCL cluster/attribute tables in Rust | zigbee | S–M |
| 10 | lora-rs/lora-rs (lorawan-encoding) | MIT | LoRaWAN PHYPayload/MAC-command parser in Rust | lora | S |
| 11 | michaelhart/meshcore-decoder | MIT | every MeshCore payload type + advert signature check + test suite | lora | S–M |
| 12 | maebli/m-bus-parser | MIT | Rust M-Bus/wM-Bus parser; 219+ test frames for records.rs; manufacturer crate | wmbus | S |
| 13 | cB-Sigma/mbus | Apache-2.0 | OMS Annex N test vectors for our AES modes | wmbus | S |
| 14 | tridentiot/zniff-rs | MIT + BSD-3 | ZLF writer/reader in Rust, CC definitions XML, EU LR region codes, a .zlf fixture with expected output | zwave | S–M |
| 15 | alphafox02/meshtastic-sniffer | GPL-3.0-or-later | LoRa codec stage-by-stage fixtures (whitening → Gray); idea: per-slot wideband channeliser | lora | S |

Runners-up: i12bp8/wmbuster (GPL-3.0, compact Techem/Qundis drivers in C), matthias-bs/BresserWeatherSensorReceiver
(MIT, Bresser incl. lightning/PM), ttu/ruuvitag-sensor (MIT, Ruuvi), OnAir-SDR's lorasat presets and LoRaWAN FSK,
bkerler/OregonDecoder's real Oregon v1/v2 WAVs (local test only).

### GitHub sweep, group 4: ft8, wspr, js8, sstv, wxsat, atv, dvbt, dab, drm, gnss, rds, analysis

How this was done:
- **Searches:** `site:github.com` web searches, standard mode, about 58 queries in all. The shared session search budget ran out during the analysis queries. The two analysis queries left over (URH, cyclostationary) were run later: jopohl/urh (GPL-3.0) is now archived, and the cyclostationary tools found (krono-i2/gr-CycloDSP with no licence, MATLAB and notebook repos) add nothing beyond the textbook FAM and SSCA estimators.
- **Facts:** every repo was checked with `gh api repos/<o>/<r>`.
  - "API" means the SPDX id came from the API.
  - "LIC", "README" or "hdr" means the LICENSE file, the README or a source header was read. This was done for every GPL-2.0, NOASSERTION or empty result where it mattered.
- **Maintained:** active means pushed within about a year, slow 1–3 years, stale older.
- **RustSDR facts:** checked by grep in this worktree.
- **One correction to the survey:** `plugins/channels/wxsat` now has NRZ-M differential decoding and the 80k interleaved mode (latest commit). The survey's "will never lock on N2-3/N2-4" note is out of date.
- **Projects that turn up in several sections:**
  - **SDRmm** (Newspicel/sdrmm): AGPL-3.0 (API), Rust, 412 stars, active. It is the same licence and language as RustSDR, so code may be copied directly. It is not in the survey.
    - It has Rust decoders for every decoder in this group: `crates/channels/src/{weak_signal/{ftx,wspr,fst4,js8,q65,msk144,jt65,jt9},sstv,wefax,apt,lrpt,atv,dvbt,dvbt/t2,dab,drm,gnss,wfm/rds,ident}`.
    - It also has `crates/modem/src/dvb/ldpc` (DVB LDPC tables, including S2X) and DVB-S2/S2X.
    - Its own docs show testing only by synthetic `fixture.rs`/`synth.rs`, the same gap as RustSDR. Its quality was not tested here.
  - **OFFgrid-SDR** (diddy-boy/OFFgrid-SDR): GPL-3.0-or-later (README; the API gives no licence). JavaScript in one `index.html`, 234 stars, active.
    - It is a browser receiver for RTL-SDR with DAB/DAB+, DRM/DRM+, FT8/FT4, WSPR, SSTV, fax, RDS and more.
    - **It decodes xHE-AAC with libxaac (Apache-2.0).** It says DRM+ was checked on real off-air recordings from three countries.
    - Its DAB and DRM code follow welle.io and Dream (both GPL-2.0-or-later).
  - **OnAir-SDR** (adswill/OnAir-SDR): in survey. The search also found it as "adswill/OnAir", which redirects there.
  - **mayhem-firmware** (portapack-mayhem/mayhem-firmware): GPL-3.0 (API), active, 5600 stars. It is HackRF PortaPack firmware with a weather-fax app and an AM PAL analog TV receiver. Its code is cut down for an MCU. Nothing new.

---

#### ft8
Queries: `ft8 decoder`, `ft8 rtl-sdr`, `ft8 sdr skimmer`, `ft4 ft8 decoder library`, `ft8 rust`

RustSDR check: `crates/ft8` has no OSD and no a-priori decoding. A grep for osd and a-priori in crates/ft8 found nothing.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| WSJTX/wsjtx | in survey | | | | | | | in survey |
| jl1nie/mfsk-core | in survey | | | | | | | in survey |
| kgoba/ft8_lib | in survey | | | | | | | in survey |
| dividebysandwich/sdroxide | in survey | | | | | | | in survey |
| rtmrtmrtmrtm/ft8mon | MIT (API) | yes | C++ | 34 | stale | **`osd.cc`: an OSD for the (174,91) LDPC under MIT**, plus `libldpc.c` and multi-pass subtraction | reads WAV; none shipped | **port** `osd.cc` (permissive, small): the quickest route to the OSD RustSDR lacks |
| rtmrtmrtmrtm/weakmon | MIT (API) | yes | Python | 81 | slow | FT8, JT65A and WSPR in Python (the same author's earlier code) | — | idea only (ft8mon supersedes it) |
| e04/ft8ts | GPL-3.0 (API) | yes | TypeScript | 19 | active | Pure TS port of WSJT-X 3.0.1 FT8/FT4: **`src/ft8/a7.ts` (a7 pass from the previous period's decodes)**, AP decoding, decode depth 1–3, contest modes (NA_VHF etc.); its README benchmark table checks it against WSJT-X, PyFT8 and ft8_lib | `__test__/ft8/*.wav` (2 files) and `__test__/ft4/*.wav` (1 file): the WSJT-X samples, GPL-3.0 | **port**: read a7/AP from readable TS rather than Fortran. Its test files double as our FT4 offset check |
| e04/ft8js | none (API; README has no licence) | no | JS | 14 | active | WASM build of ft8_lib | — | not usable (no licence; ft8_lib itself is MIT) |
| ok1cdj/FT8web | GPL-3.0 (API) | yes | TS | 7 | active | Web UI on ft8ts | — | nothing new |
| G1OJS/PyFT8 | GPL-3.0 (API) | yes | Python | 40 | active | FT8 RX/TX in three files; its README says about 70 % of WSJT-X | — | nothing new |
| pavel-demin/ft8d | GPL-3.0 (API) | yes | Fortran | 30 | slow | The minimal WSJT-X ft8 decoder build | — | nothing new (= WSJT-X) |
| Guenael/rtlsdr-ft8d | none (API, README) | no | C | 47 | slow | RTL-SDR front end on ft8_lib, PSK Reporter upload; marked "stalled" | — | not usable |
| Claudio-Sjo/rtlsdr-ft8d | none (API, README) | no | C++ | 3 | active | Fork-like rework of the above, adds TX | — | not usable; TX part excluded |
| mbroihier/ft8mon | MIT (API) | yes | C++ | 0 | slow | Fork of ft8mon with RTL-SDR input | — | nothing new (fork of ft8mon) |
| F5OEO/ft8_lib | MIT (API) | yes | C++ | 5 | stale | Fork of kgoba/ft8_lib | — | nothing new (fork) |
| lazywalker/DigiSkimmer | GPL-2.0 (LIC + README "Version 2.0"; no or-later found) | no | Python | 73 | slow | KiwiSDR skimmer that calls the WSJT-X binaries | — | not usable / nothing new |
| alexranaldi/CWSL_DIGI | GPL-3.0 (API) | yes | C++ | 35 | slow | Multi-band skimmer that calls the jt9/wsprd binaries, spot upload | — | idea only (multi-band skimmer layout) |
| OE6CLD/Pocket-FT8 | none (fork of Rotron/Pocket-FT8) | no | — | 0 | stale | Teensy transceiver | — | not usable; TX excluded |
| Rhizomatica/sbitx | none (fork of afarhan/sbitx) | no | C | 2 | slow | `modem_ft8.c` (ft8_lib glue) in a transceiver | — | not usable |
| jeremybox/DigitalRadioReceiverSupport | 404 | — | — | — | — | — | — | gone |
| Newspicel/sdrmm `weak_signal/ftx` | AGPL-3.0 (API) | yes | Rust | 412 | active | FT8/FT4 with `engine/recall.rs` and `expect.rs` (AP-like expectation), `comparison.rs` | synthetic fixtures | **read** for the Rust layout of AP/recall; compare decode counts |
| GitHub topic "ft8" | — | — | — | — | — | link list | — | link list only |

#### wspr
Queries: `wspr decoder`, `wspr rtl-sdr`, `wspr sdr wsprd`, `wspr rust`, `fst4w decoder`

RustSDR check: `crates/wspr` has the Type 2/3 hash as a `shortcut` and no FST4W.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| Guenael/rtlsdr-wsprd | in survey | | | | | | | in survey |
| Newspicel/sdrmm `weak_signal/wspr`, `fst4` | AGPL-3.0 (API) | yes | Rust | 412 | active | WSPR with Fano and message pack/unpack; **FST4 (`fst4/{search,narrow,code,tables}.rs`), which covers FST4W in Rust** | synthetic | **port** the FST4/FST4W decode directly (same licence and language). Check it against the WSJT-X FST4W sample |
| pavel-demin/wsprd | GPL-3.0 (API) | yes | C | 14 | slow | The minimal wsprd build from WSJT-X | — | nothing new |
| jj1bdx/wspr-cui | GPL-3.0 (API) | yes | C | 8 | slow | wsprd + wsprcode from WSJT-X 2.7.1 as CLI tools | — | test aid: `wsprcode` makes reference symbol sets for our encoder tests |
| WSPRpi/WSPR-Decoder | GPL-3.0 (API) | yes | C | 12 | stale | K9AN decoder using stdin/stdout | — | nothing new |
| mfkiwl/WSPR-Decoder | GPL-3.0 | yes | — | 0 | stale | fork of WSPRpi | — | nothing new (fork) |
| k9an/wsprcan | none (API; README has no licence) | no | C | 18 | stale | The original wsprd | — | not usable (use WSJT-X's copy) |
| saitohirga/WSJT-X | GPL-3.0 (API) | yes | C++ | 50 | slow | Mirror of WSJT-X | — | mirror only |
| JvanKatwijk/qt-wspr | GPL-2.0-or-later (hdr `devices/deviceselect.cpp`) | yes | C++ | 5 | slow | SDR front end + wsprd | — | nothing new |
| PA7T/sdr_wspr (now UsulNaib/sdr_wspr) | GPL-3.0 (API) | yes | C | 10 | stale | 8-channel Red Pitaya WSPR receiver | — | idea only (multi-band) |
| Guenael/airspy-wsprd | none (API) | no | C | 18 | stale | Airspy version of rtlsdr-wsprd | — | not usable |
| F5OEO/airspy-wsprd | none | no | C | 4 | stale | fork of the above | — | not usable |
| rrobinett/wsprdaemon | none (API, README) | no | Shell | 51 | active | Multi-receiver wsprd service and noise logging | — | not usable (idea: noise-level logging) |
| swharden/WsprSharp | MIT (API) | yes | C# | 10 | slow | Message encode/decode (Type 1) | — | nothing new |
| jhlywa/wspr | MIT (API) | yes | Rust | 1 | active | no_std Type 1 **encoder** only | — | nothing new (TX-side symbols only) |
| illdefined/wsprspots | permissive custom (Licence file: "permission is granted to deal in this work without restriction") | yes | Rust | 6 | slow | ADIF logs from WSPRnet dumps | — | nothing new |
| zinkwazi/wspr-zero | MIT (README) | — | Shell | 15 | slow | Pi Zero WSPR TX + RX | — | **excluded** (TX); the RX side is wsprd |
| GitHub topic "wspr" | — | — | — | — | — | link list | — | link list only |

#### js8
Queries: `js8call decoder`, `js8 sdr`, `js8call rust`, `js8 rtl-sdr skimmer`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| JS8Call-improved/JS8Call-improved | in survey | | | | | | | in survey |
| js8call/js8call | in survey | | | | | | | in survey |
| dougsko/js8d | MIT (API) | ? | Go + C++ | 0 | slow | Headless JS8 daemon. Its `libjs8dsp` (C++ BP decoder, varicode) looks derived from JS8Call (GPL-3.0); provenance not checked | — | idea only (headless/REST); do not rely on the MIT label for the DSP |
| Newspicel/sdrmm `weak_signal/js8` | AGPL-3.0 (API) | yes | Rust | 412 | active | JS8 code, varicode and model in Rust | synthetic | read only; RustSDR's JS8 is already fuller (directed messages, JSC) |
| jfrancis42/js8net (now js8net-legacy) | MIT (API) | yes | Python | 29 | active | JS8Call API client | — | nothing new (API wrapper) |
| jsherer/ft8call | none (API) | no | — | 55 | stale | The FT8Call predecessor | — | not usable |
| redfox0x20/js8call_lib | 404 | — | — | — | — | crates.io-only API wrapper | — | gone |
| alexranaldi/CWSL_DIGI | see ft8 | | | | | Needs JS8Call installed | — | nothing new |

No new JS8 decoder with test audio was found. The JS8Call-improved WAVs (in survey) remain the only test set.

#### sstv
Queries: `sstv decoder`, `sstv rtl-sdr`, `sstv rust`, `sstv sdr python decoder iss`, `weather fax wefax decoder`, `hf fax radiofax sdr`

RustSDR check: `plugins/channels/sstv` has only 120 LPM fax (`lpm` appears twice) and starts SSTV from the VIS code.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| xdsopl/robot36, ON4QZ/QSSTV, windytan/slowrx, colaclanth/sstv, n5ac/mmsstv | in survey | | | | | | | in survey |
| jasonherald/slowrx.rs | MIT (API) | yes | Rust | 2 | active | A Rust port of slowrx: VIS, FSK ID, slant, PD240, Robot 24/72. **Its README says PD120/PD180/Robot 36 were validated on real ARISS captures** (`tests/ariss_fram2_validation.md`) | ARISS SSTV corpus with reference JPGs, used by its tests (licence of the ARISS audio not stated) | **port** the slant/sync code (MIT Rust) and **use the ARISS corpus as our first real-audio SSTV test** |
| smolgroot/sstv-decoder | 0BSD (API) | yes | TS | 39 | active | Browser Robot36 port: Robot36/72, Scottie S1/S2, PD120/160/180, sync-width mode detection (9 ms / 20 ms), per-mode docs `doc/*.md` | — | idea only (Robot36 in survey is the source) |
| vmsv/sstv-decoder | 0BSD | yes | TS | 0 | active | fork of smolgroot | — | nothing new (fork) |
| emm312/rsstv | GPL-3.0 (API) | yes | Rust | 2 | slow | Martin M1 only | — | nothing new |
| connorwalsh/sstv (now asmr-hex/sstv) | AGPL-3.0 (API) | yes | Rust | 0 | stale | SSTV tools, early stage | — | nothing new |
| martinber/rtlsdr_sstv | MIT (API) | yes | Python | 7 | stale | PD120 modulator/demodulator study | — | nothing new |
| raufaser/pd120_decoder | MIT | yes | — | 0 | stale | fork of reynico/pd120_decoder (same code) | — | nothing new (fork) |
| ParkerCode/DySSTV | MIT (API) | yes | Python | 3 | stale | Custom non-standard SSTV | — | nothing new |
| nymda/WinSSTV | none | no | C | 3 | slow | Encoder | — | excluded (TX encoder), not usable |
| DominikAuras/pySSTV | MIT (fork of dnet/pySSTV) | yes | — | 0 | stale | Generator | — | excluded (TX generator) |
| HerrZatacke/sstv | 404 | — | — | — | — | — | — | gone |
| Newspicel/sdrmm `sstv`, `wefax` | AGPL-3.0 (API) | yes | Rust | 412 | active | SSTV `modes.rs` and `carrier.rs`. **WEFAX with `phasing.rs` and `tones.rs`** in Rust | synthetic | read `wefax/phasing.rs` for phasing and LPM handling |
| wojlin/WEFAX | MIT (API) | yes | Python | 33 | slow | WEFAX at **60/90/100/120/180/240 LPM**, IOC 288/576 | — | **port** the LPM table and line timing (MIT): removes the 120-LPM `shortcut` |
| seandepagnier/weatherfax_pi | GPL-3.0 (API) | yes | C++ | 25 | slow | OpenCPN fax decoder: audio to image, schedules, georeferencing of fax charts | — | idea only (chart georeferencing) |
| fcordov/wefax | GPL-3.0 (API) | yes | — | 1 | slow | Atari 8-bit fax interface | — | nothing new |
| adulau/rifp | BSD-2-Clause (API) | yes | Python | 18 | active | **New experimental image protocol** (CPFSK 4800, CCITT G3/G4 codecs); not WEFAX | — | nothing new for fax; possible new decoder (low value) |
| ka9q/ka9q-radio | GPL-3.0 (API) | yes | C | 366 | active | Multichannel SDR core; no fax/SSTV decoder of its own | — | nothing new |
| Un1xG0d/StarStream | none | no | Python | 17 | active | ISS/NOAA automation | — | not usable |
| GitHub topic "sstv" | — | — | — | — | — | link list | — | link list only |

#### wxsat
Queries: `noaa apt decoder`, `meteor lrpt decoder`, `weather satellite rtl-sdr`, `meteor m2 lrpt sdr`, `apt lrpt rust`, `noaa apt rtl-sdr image`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| SatDump/SatDump, martinber/noaa-apt, Xerbo/aptdec, artlav/meteor_decoder, dbdexter-dev/meteor_demod, dbdexter-dev/meteor_decode | in survey | | | | | | | in survey |
| f2re/SatDump | GPL-3.0 | yes | — | 0 | active | fork of SatDump | — | nothing new (fork) |
| dvdesolve/glrpt | GPL-3.0 (API) | yes | C | 39 | stale, archived | GUI LRPT receiver (from mlrpt): QPSK/OQPSK, 72k and 80k interleaved, live image | — | nothing new (RustSDR now has NRZ-M and 80k) |
| Newspicel/sdrmm `apt`, `lrpt` | AGPL-3.0 (API) | yes | Rust | 412 | active | APT `telemetry.rs` (wedge calibration) and `geometry.rs`; LRPT demod/link/JPEG | synthetic | **read** `apt/telemetry.rs` and `geometry.rs` for wedge contrast and map geometry in Rust |
| pietern/apt137 | MIT (API) | yes | C | 33 | stale | Small APT decoder | — | nothing new |
| Alexander-Barth/APTDecoder.jl | MIT (API) | yes | Julia | 11 | slow | APT decode **with georeferencing from TLE** and plots | — | idea only (permissive georeference maths) |
| pat8901/aptdemod | GPL-3.0 (API) | yes | C | 2 | slow | Light APT decoder | — | nothing new |
| SudoFoundry/Aura (now TheSudoCoders/Aura) | GPL-3.0 (API) | yes | Python | 2 | stale | APT decoder script | — | nothing new |
| luigifcruz/weatherdump | none (API, README) | no | Go | 37 | slow | LRPT/HRPT toolkit | — | not usable |
| altillimity/AltiWx | none (API, README) | no | C++ | 35 | slow | Automated station | — | not usable |
| altillimity/auto137 | MIT (API) | yes | Python | 18 | stale, archived | Pass scheduler around meteor_demod/decoder | — | nothing new |
| jimtwotiger/altiwx (JimZGChow/AltiWx) | none (fork) | no | — | 0 | stale | fork of AltiWx | — | not usable |
| jekhokie/raspberry-noaa-v2 | GPL-3.0 (API) | yes | Jinja | 653 | active | Pi automation around SatDump etc. | — | nothing new |
| ve3elb/raspberry-noaa-v2 | GPL-3.0 | yes | — | 0 | stale | fork | — | nothing new (fork) |
| sp3rat/autowx, rhaamo/autowx | MIT (forks of cyber-atomus/autowx) | yes | Python | 0 / 6 | stale | Pass automation | — | nothing new |
| nootropicdesign/wx-ground-station | MIT (API) | yes | JS | 35 | stale | Pi station uploading to S3 | — | nothing new |
| pfranchini/weather-satellites | none (API, README) | no | Shell | 46 | slow | Scripts | — | not usable |
| wjlafrance/rtlsdr-satellite-weather | none | no | Shell | 2 | stale | Scripts | — | not usable |
| andriux26/su_firewolu_raspinoaav3 | GPL-3.0 (API) | yes | Shell | 1 | slow | Scripts | — | nothing new |
| mfkiwl/lrpt_decoder | none (fork of sneavem/lrpt_decoder) | no | — | 0 | slow | — | — | not usable |
| NAP3XD/Setup-Meteor-M-N2-… | none | no | — | 6 | stale | Setup guide | — | nothing new |
| tkerr/rpi-sdr | BSD-style (LIC read; API NOASSERTION) | yes | Python | 11 | slow | Radiosonde station (not wxsat) | — | nothing new |

No repo found ships a licensed real LRPT or APT recording.

#### atv
Queries: `analog tv pal decoder sdr`, `fpv video analog receiver hackrf`, `analog tv rtl-sdr`, `pal ntsc rust sdr video demodulator`

RustSDR check: `plugins/channels/atv` has no comb filter or PLL demodulator (`secam` appears once, as "not supported").

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| isaacbentley/fpv-drone-analog-rs, isaacbentley/fpv-viewer-rs, mattgodbolt/PALindrome, martinmarinov/TempestSDR | in survey | | | | | | | in survey |
| Newspicel/sdrmm `atv` | AGPL-3.0 (API) | yes | Rust | 412 | active | **`transform.rs` (a transform/comb PAL chroma decoder)**, `secam.rs`, chroma/luma split, sync | synthetic | **port** `transform.rs` for better PAL colour (direct copy allowed) |
| oyvindln/vhs-decode (fork of happycube/ld-decode) | GPL-3.0 (API) | yes | Python/C++ | 2159 | active | Composite (CVBS) PAL/NTSC decode, chroma separation, SECAM chroma (`tests/unit/test_secam_chroma.py`). The ld-decode family's chroma decoders (2D/3D comb, PAL transform) | `tests/hifi_fixtures/VHS_PAL_HiFi_FM_RF_8-bit_10msps_5sec.flac` (25 MB, FM RF, GPL-3.0 repo) | idea / reference for the comb filter; the RF fixture is a VHS FM-RF test, not broadcast |
| RadioI/vhs-decode | GPL-3.0 | yes | — | 0 | active | fork of vhs-decode | — | nothing new (fork) |
| kFYatek/color_modem | Unlicense (API) | yes | Python | 16 | stale | Models of PAL/NTSC/SECAM coding, with simple and **3D comb** PAL decoders (`color_modem/comb.py`) | — | **port** the comb decoder (public domain, small) |
| kik/sdr-tv | none (API) | no | Python | 67 | stale | RTL2832U NTSC viewer | — | not usable |
| LubomirJagos/sdr-tv | none (fork) | no | — | 0 | stale | fork | — | not usable |
| Twotoz/C5VRX | GPL-3.0 (API) | yes | C | 650 | active | Analog 5.8 GHz FPV receiver on an ESP32-C5 Wi-Fi PHY (sync recovery from very little data) | — | idea only |
| valadaptive/ntsc-rs (ntsc-rs/ntsc-rs) | MIT/Apache-2.0/ISC (LIC files; API NOASSERTION) | yes | Rust | 2804 | active | VHS/NTSC **effect** emulator, no RF demod | — | idea only (could make degraded test video for the synth) |
| LucianoTheWindowsFan/pal-rs | same as ntsc-rs (fork) | yes | Rust | 8 | slow | PAL effect fork | — | nothing new |
| tomneda/hacktv, fsphil/hacktv, m4rm0k/hacktv | GPL-3.0 | — | C | — | — | Analog TV transmitter | — | **excluded** (transmit only) |
| vrunk11/fl2k_2 | GPL-2.0 | — | C | 10 | active | FL2000 transmit (fork of osmo-fl2k) | — | **excluded** (transmit) |
| OpenHD/OpenHD, RomanLut/hx-esp32-cam-fpv | GPL-3.0 / MIT | — | C++/C | 2713 / 262 | active | Digital Wi-Fi FPV links | — | **excluded** (own digital links; wfb-style keys, per survey) |
| portapack-mayhem (eried/… redirects there) | GPL-3.0 | yes | C | 5600 | active | AM PAL receiver app | — | nothing new |

#### dvbt
Queries: `dvb-t receiver sdr`, `dvb-t2 decoder`, `dvb-t ofdm demodulator hackrf`, `dvb-t rust`, `dvb-t2 sdr receiver ldpc`

RustSDR check: `plugins/channels/dvbt` has DVB-T2 P1 detection only. `ldpc` was not found.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| f4exb/sdrangel, drmpeg/gr-dvbs2rx, drmpeg/gr-dvbt2, gnuradio/gnuradio, xdsopl/LDPC, OnAir-SDR | in survey | | | | | | | in survey |
| Newspicel/sdrmm `dvbt`, `dvbt/t2`, `modem/dvb` | AGPL-3.0 (API) | yes | Rust | 412 | active | **DVB-T2 receive chain in Rust**: `t2/{acquire,signalling,bicm,demap,interleave,equalize,schedule}.rs`, `t2/en302755/*`. DVB-T `tps.rs`. **LDPC with the DVB tables** (`modem/src/dvb/ldpc/tables`, S2X too), BB frames, plus DVB-S2/S2X | synthetic plus `t2/rf_tests.rs` | **top port**: same licence and language, it replaces most of the L-effort T2 work. Check it on gr-dtv/w6rz vectors first |
| igorauad/gr-dvbs2rx | GPL-3.0 (API) | yes | C++ | 140 | slow | **Complete DVB-S2 receiver** (PL sync, LDPC with SIMD, BCH), with RTL-SDR/USRP/Pluto front ends | — | reference for QO-100 DATV (shares LDPC with T2) |
| AsriFox/gr-dvbs2rx | GPL-3.0 | yes | C++ | 1 | slow | fork of igorauad, faster BCH | — | nothing new (fork) |
| drmpeg/gr-dvbs2rxx | GPL-3.0 (API) | yes | C++ | 1 | slow | Experimental variant | — | nothing new |
| BogdanDIA/gr-dvbt | none (API, README) | no | C++ | 200 | stale | DVB-T RX/TX, merged into gr-dtv | — | not usable (use gr-dtv, in survey) |
| ttrftech/gr-dvbt | none (fork) | no | — | 2 | stale | fork | — | not usable |
| realraum/hackrf-dvb-t | none (API) | no | Python | 66 | stale | DVB-T(2) **transmit** for HackRF | — | **excluded** (transmit; no licence) |
| drmpeg/dtv-utils | GPL-3.0 (API) | yes | C | 62 | active | Bitrate calculators + TX scripts | — | idea only: the bitrate tables help check our TS-rate maths; TX parts excluded |
| drmpeg/gr-dvbt2ll | GPL-3.0 (API) | — | C++ | 19 | slow | Low-latency T2 transmitter | — | **excluded** (transmit); test-vector source only |
| mighty-p/t2scan | GPL-2.0-or-later (hdr `char-coding.c`) | yes | C | 14 | slow | Linux DVB T2 channel scan, **DVB text charset conversion** (`char-coding.c`) | — | idea: charset for SDT service names |
| gfto/dvblast | GPL-2.0-or-later (hdr `dvblast.c`) | yes | C | 93 | stale | TS demux: PSI/SI, EIT, service filtering | — | idea only (EIT/EPG parsing if we add it) |
| Me-TV/Me-TV | GPL-3.0 (API) | yes | Rust | 53 | stale | Kernel-DVB viewer (no SDR) | — | nothing new |
| russel/DVBTune | GPL-3.0 (API) | yes | Rust | 3 | stale | channels.conf maker on libdvbv5 | — | nothing new |
| daniestevez/dvb-gse | Apache-2.0 (API) | yes | Rust | 30 | active | DVB-GSE (generic stream encapsulation) | — | later, for DVB-S2 GSE streams only |
| martinmarinov/AndroidDvbDriver (signalwareltd/…) | GPL-2.0 (API; not checked further) | ? | Java | 268 | slow | Android USB DVB tuner driver | — | nothing new (hardware DVB) |
| mfkiwl/leansdr | GPL-3.0 (fork of pabr/leansdr) | yes | — | 0 | stale | fork | — | nothing new |
| GitHub topic "dvb-t" | — | — | — | — | — | link list | — | link list only |

#### dab
Queries: `dab decoder sdr`, `dab+ rtl-sdr`, `dab radio rust`, `dab+ receiver ofdm fic`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| AlbrechtL/welle.io, JvanKatwijk/qt-dab, JvanKatwijk/dab-cmdline, williamyang98/DAB-Radio, KejPi/AbracaDABra, opendigitalradio/dablin | in survey | | | | | | | in survey |
| welle.io forks (sheimers, tenzap, herrhotzenplotz, probonopd, SvajkaJ) and sheimers/qt-dab, raufaser/dab-cmdline | as upstream | | | | | forks | — | nothing new (forks) |
| Newspicel/sdrmm `dab` | AGPL-3.0 (API) | yes | Rust | 412 | active | DAB in Rust: `packet.rs` (packet mode), `pad/mot/*`, `pad/label`, `prs.rs`, `superframe.rs`, `protection.rs` | synthetic | **port** packet mode and the MOT directory parts (direct copy; same language) |
| andrmuel/gr-dab | GPL-3.0 (API) | yes | C++ | 106 | active | GNU Radio DAB/DAB+ RX; `grdab` CLI | — | nothing new beyond welle.io |
| kit-cel/gr-dab | GPL-3.0 (fork) | yes | C++ | 45 | slow | fork with FIC source/sink and GUI | — | nothing new |
| kwanty/sdrdab | LGPL-3.0 (API) | yes | C++ | 21 | stale | DAB+ decoder for RTL2832U. Its README restricts the test recordings' licence | none usable (restricted) | nothing new |
| rri-reds/sdrdab | LGPL-3.0 (fork) | yes | — | 0 | stale | fork; to-do: FIC soft combining across CIF repeats | — | idea only |
| williamyang98/SDRPlusPlus-DAB-Radio-Plugin | MIT (API) | yes | C++ | 48 | active | SDR++ plugin on DAB-Radio | — | nothing new |
| petrj/RadI0 | GPL-2.0 (LIC + README "GNU GPL v2"; source files have no header) | no | C# | 9 | active | FM + DAB+ (FIC, Viterbi, RS, AAC framing) | — | not usable |
| LichP/dabtools | GPL-3.0 (fork of Opendigitalradio/dabtools) | yes | C | 1 | slow | ETI recording from RTL-SDR | — | nothing new |
| sheimers/libdabplus | GPL-3.0 (API) | yes | C++ | 1 | stale | Wrapper on dabtools | — | nothing new |
| maydavid/rtl-dab | none (API; README lists GPL parts but no licence of its own) | no | C | 28 | stale | DAB/DAB+ receiver | — | not usable |
| svenali/waverider | GPL-3.0 (API) | yes | C++ | 6 | slow | DAB+ radio server | — | nothing new |
| diddy-boy/OFFgrid-SDR | GPL-3.0-or-later (README) | yes | JS | 234 | active | Browser DAB/DAB+ with SlideShow, MP2 via pl_mpeg (MIT) | — | nothing new for DAB |
| turbyho/DABDUINO, device-automation-bus/dab-adapter-rs | — | — | — | — | — | Hardware shield / a different "DAB" | — | not relevant |
| GitHub topic "dabplus" | — | — | — | — | — | link list | — | link list only |

#### drm
Queries: `drm decoder digital radio mondiale`, `drm receiver sdr dream`, `drm30 rtl-sdr xhe-aac`, `drm rust radio mondiale`

RustSDR check: `plugins/channels/drm/src/lib.rs:18` reads `shortcut: xHE-AAC/USAC decode not implemented`.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| f4exb/sdrangel (modemdrm), JvanKatwijk/drm-receiver, jketterl/openwebrx, luarvique/openwebrx | in survey | | | | | | | in survey |
| Drm-tools/dream | GPL-2.0-or-later (COPYING + README hdr "either version 2 … or any later") | yes | C++ | 6 | active | **New info: Dream's official home is now this GitHub org** (SourceForge says so). The repo has no sample files; the SourceForge recordings remain the test set | — | in survey (update the URL) |
| rafael2k/dream | GPL-2.0-or-later (fork of Drm-tools/dream) | yes | C++ | 5 | active | fork | — | nothing new |
| diddy-boy/OFFgrid-SDR | GPL-3.0-or-later (README) | yes | JS | 234 | active | DRM30 + **DRM+ checked on real off-air recordings**, **xHE-AAC via libxaac (Apache-2.0, AOSP)**, Journaline. It follows Dream's tables. The libxaac source and build script are in `licenses/libxaac` | none shipped (the recordings came from a third party) | **port idea: use libxaac to close the xHE-AAC `shortcut`.** Apache-2.0 can be combined with AGPL-3.0 (C library, like faad2). Read its DRM table code as a second check on SDRangel |
| Newspicel/sdrmm `drm` | AGPL-3.0 (API) | yes | Rust | 412 | active | DRM in Rust: `cells.rs` (pilot/cell layout from phase tables), `fac.rs`, `sdc.rs`, `msc.rs`, `mlc.rs`, `text.rs`, `playout.rs` | synthetic | **port candidate**: Rust cell maps/MLC to replace RustSDR's stand-in tables. Check every table against SDRangel `drmcellmap` and the Dream recordings first |
| fwunsch/gnuradio_drm (fewu/… redirects there) | GPL-3.0 (API) | yes | Python | 17 | stale | GNU Radio DRM TX and partial RX | — | nothing new; TX part excluded |
| kit-cel/gr-drm | GPL-3.0 (API) | — | C++ | 77 | stale | DRM/DRM+ **transmitter** | — | **excluded** (transmit); offline test-vector maker at most |
| Dxing.org DRM receiver | GPL-2.0 per rtl-sdr.com; no GitHub repo found | ? | — | — | — | fork of drm-receiver | — | not checked (repo not found) |

#### gnss
Queries: `gnss software receiver gps sdr`, `gps rtl-sdr software receiver`, `gnss sdr rust`, `galileo e1 software receiver python`, `beidou glonass sdr receiver`, `gps l1 c/a acquisition tracking decoder`

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| gnss-sdr/gnss-sdr, tomojitakasu/PocketSDR, RTKLIB (both), taroz/GNSS-SDRLIB, daniestevez/galileo-osnma, rtk-rs/rinex (now nav-solutions/rinex), berthubert/galmon, osqzss/gps-sdr-sim | in survey | | | | | | | in survey |
| gnss-sdr mirrors (Gastd, yrluo, v3tech, joh2511), alboratech/PocketSDR (fork), mahtin/galmon, sjcjonker/galmon | as upstream | | | | | forks/mirrors | — | nothing new |
| **mx4/gnss-rcv** | MIT (API) | yes | Rust | 16 | active | GPS/QZSS L1 C/A + **Galileo E1-B** receiver in Rust, the same scope as RustSDR. Reads many IQ formats (2xi16, 2xf32, 1/2/4-bit, SigMF) and live RTL-SDR. Integration test `tests/gpssim.rs` generates and solves a gps-sdr-sim file | **`resources/manifest.json` + `fetch.py` list about 20 public real recordings**, e.g. ION RTL-SDR L1 `RTLSDR_Bands-L1.uint8` (245 MB, 60 s, fix in NL), ION HackRF int8 (1.2 GB), ION LimeSDR, Zenodo SigMF GPS-L1 (240 MB), TEXBAT clean-static, Tampere Galileo+GPS, FGI OSNMA set, PocketSDR Bonn/Eindhoven captures. Fetched, not bundled; each source has its own terms | **test data now**: fetch the ION RTL-SDR uint8 file, which is exactly the `.cu8` form `tests/capture.rs` reads. **Port** its multi-format readers (MIT, Rust) |
| codyd51/gypsum | MIT (README "## License MIT"; API none) | yes | Python | 383 | slow | GPS receiver from scratch, with a four-part write-up | **release asset: 12.7 GiB real RTL-SDR capture (2xf32), MIT repo** | test data (large); idea for the tutorial-level docs |
| annappo/GPS-SDR-Receiver | GPL-3.0 (API) | yes | Python | 18 | active | Real-time GPS fix from RTL-SDR/Airspy in Python | — | nothing new |
| aproposorg/sydr | Apache-2.0 (API) | yes | Python | 18 | slow | GNSS SDR built for **comparing algorithms** (acquisition/tracking variants) | — | idea only (benchmark harness) |
| mfkiwl/sydr | Apache-2.0 (fork) | yes | — | 0 | slow | fork | — | nothing new |
| aproposorg/c_sydr | none (API, README) | no | C | 2 | slow | C port of SyDR | — | not usable |
| nlsfi/FGI-GSRx | GPL-3.0 (API) | yes | MATLAB | 204 | active | Multi-GNSS (GPS, Galileo, BeiDou, GLONASS, NavIC) software receiver **with OSNMA** | a raw Galileo I/NAV `.sbf` sample in `osnma/example/` (600 KB) | reference for BeiDou B1I; OSNMA test file |
| Algafix/OSNMA | EUPL-1.2 (API) | yes (EUPL-1.2 lists GPL/AGPL-3.0 as compatible) | Python | 56 | active | Galileo OSNMA in Python, ICD test vectors in CI | **Real Galileo I/NAV recordings (`.sbf`)**: open sky, old town, a walk, 24 h (47 MB) | **test data** to check the galileo-osnma integration on real navigation bits |
| astromarc/osnmaPython | MIT (README badge; API none) | yes | Python | 8 | stale | OSNMA in Python | — | nothing new |
| JuliaGNSS/GNSSReceiver.jl, GNSSDecoder.jl | MIT (API / LICENSE.md) | yes | Julia | 17 / 3 | active | Receiver + LNAV/I/NAV decoder | — | idea only |
| MalteGruber/gps-L1-receiver | none (API, README) | no | Python | 2 | stale | Offline one-satellite receiver | — | not usable |
| radiojitter/GPS_Taroz | none | no | C | 5 | stale | GNSS-SDRLIB on Windows | — | not usable |
| gps-sdr/gps-sdr, maiar/gps-sdr | none | no | C++ | 107 | stale | Old USRP/GN3S receiver | — | not usable |
| natronics/gps | GPL-2.0 (API; not checked further) | ? | Notebook | 10 | stale | Course notebooks | — | nothing new |
| JonasBchrt/snapshot-gnss-data | ISC (API) | yes | Python | 7 | slow | SnapperGPS snapshot readers | SnapperGPS snapshot datasets (external) | idea only (snapshot positioning) |
| nav-solutions/gnss (rtk-rs/gnss) | MPL-2.0 (API) | yes | Rust | 11 | active | Constellation/SV/timescale types | — | nothing new (we have our own) |
| lll9p/anywhere-sdr | MIT (API) | — | Rust | 16 | active | GPS L1 signal **simulator for transmission** | — | **excluded** as a TX tool. Offline file generation is the same case as gps-sdr-sim (in survey) |
| barbeau/awesome-gnss | Apache-2.0 | — | — | 618 | active | link list | — | link list only |

#### rds
Queries: `rds decoder fm`, `rds rtl-sdr`, `rds rbds rust`, `rds tmc rt+ decoder sdr`

RustSDR check: `crates/sdr-dsp/src/rds.rs` has no AF, ECC, PTYN or RT+. `rbds` is mentioned only once.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| windytan/redsea, ChristopheJacquet/RdsSurveyor (+2), bastibl/gr-rds | in survey | | | | | | | in survey |
| kkonradpl/librdsparser | LGPL-2.1-or-later (README) | yes | C | 15 | slow | **Progressive text correction** (builds PS/RT from repeated groups, weighted by block errors), ECC country lookup, RDS + RBDS PTY text tables, AF, PTYN, CT; unit and functional tests. Used by FM-DX tools | its unit tests | **port** the progressive correction (a direct answer to noisy PS/RT) and the RBDS PTY table |
| williamyang98/FM-Radio | MIT (API) | yes | C++ | 44 | slow | WFM stereo + RDS decoder (permissive) | — | idea only (redsea is fuller) |
| Newspicel/sdrmm `wfm/rds` | AGPL-3.0 (API) | yes | Rust | 412 | active | RDS block sync and `presence.rs` (detecting whether RDS is there at all) | synthetic | idea only |
| es5nhc/rdsdemod | MIT (API) | yes | Python | 5 | stale | GNU Radio RDS to hex for RDS Spy | — | nothing new |
| itdaniher/rtlsdr-rds-demod | none (API, README) | no | Python | 17 | slow | RTL-SDR RDS mash-up | — | not usable |
| csdexter/RDSDecoder | LGPL-3.0 (README "released under the LGPL version 3") | yes | C++ | 11 | stale | Arduino RDS group decoder | — | nothing new |
| njfdev/rtlsdr-radio | none (API, README) | no | Rust | 17 | active | Rust RTL-SDR app with FM/RDS | — | not usable |
| skynetto/RadioRds | none | no | C++ | 0 | stale | Si470x RDS with "TMC decrypting" | — | **excluded** (decrypts encrypted TMC without the user's own key) and not usable |
| tomck/redsea, pinhodb/gr-rds (boggonpi) | as upstream (forks) | | | | | forks | — | nothing new |
| Exhar/PiFmRds | GPL-3.0 (fork) | — | C | 0 | stale | RDS **transmitter** | — | **excluded** (transmit) |
| rds-rs crate | GitHub repo not found | — | Rust | — | — | "decoding RDS/RBDS" crate (docs.rs only) | — | not checked |

#### analysis
Queries: `modulation recognition classification sdr`, `signal identification classifier rtl-sdr`, `baud rate estimation symbol rate psk`, `signal analysis sdr inspector suscan`, `automatic modulation classification rust` (search budget ran out before the URH and cyclostationary queries)

RustSDR check: `plugins/channels/analyser` has baud from pulse timing, mentions PSK only as a guess, and has no x^N spectra or constellation.

| Repo | Licence (how checked) | OK | Lang | Stars | Maintained | Decodes / has that we lack | Test data | Verdict |
|---|---|---|---|---|---|---|---|---|
| BatchDrake/suscan, BatchDrake/sigutils, gnuradio/gr-inspector | in survey | | | | | | | in survey |
| BatchDrake/SigDigger | LGPL-3.0 (API) | yes | C++ | 2961 | active | The suscan GUI: inspector UI, symbol recorder, transition and Doppler tools | — | idea only (UI layout for an inspector tab) |
| jopohl/urh | GPL-3.0 (API) | yes | Python | 12649 | slow, archived | **`src/urh/ainterpretation/AutoInterpretation.py` (15 KB): guesses ASK/FSK/PSK, bit length (samples per symbol), centre and noise level** from one burst, then demodulates to bits | its tests use IQ snippets | **port** the auto-interpretation for burst signals: fills the "unknown OOK/FSK → bits" gap |
| miek/inspectrum | GPL-3.0 (API) | yes | C++ | 2569 | slow | Offline IQ viewer with cursors for symbol-rate measurement, amplitude/frequency/phase plots | — | idea only (cursor baud measurement) |
| ainfosec/FISSURE | GPL-3.0 (API) | yes | Python | 2097 | active | RF framework: target signal identification (by feature matching), protocol library; much of it transmits or attacks | — | idea only. Its attack/TX parts are **excluded** |
| TorchDSP/torchsig | MIT (API) | yes | Python | 398 | active | Generator of labelled signals for **50+ modulations** (Sig53 / wideband sets) and classifier baselines | generates datasets | **test data**: a labelled set to measure our classifier's hit rate (generate offline) |
| brysef/rfml | BSD-3-Clause (API) | yes | Python | 200 | slow | PyTorch AMC networks, RadioML loaders | RadioML set (external) | idea only (a neural model would need a runtime) |
| Singingkettle/ChangShuoRadioRecognition | Apache-2.0 (API) | yes | Python | 80 | active | Collection of AMC deep-learning models | — | idea only |
| kostino/AMCDataGen | none (API) | no | Python | 4 | slow | Constellation dataset generator | — | not usable |
| sayZeeel/EE5611_project | none | no | Notebook | 18 | stale | Course AMC project | — | not usable |
| randaller/cnn-rtlsdr | none (API, README) | no | Python | 340 | stale | CNN classifier on RTL-SDR spectra | — | not usable |
| jamesshao8/cnn-limesdr | none | no | Python | 16 | stale | Fork-like version for LimeSDR | — | not usable |
| PaulsGitHubs/PyTorch-cnn-rtlsdr | "GNU License" (README, version unstated; API none) | no | Python | 8 | slow | PyTorch CNN classifier | — | not usable (licence unclear) |
| xqtr/PySpecSDR | GPL-3.0 (API) | yes | Python | 108 | active | Text-mode spectrum analyser with signal detection | — | nothing new |
| Newspicel/sdrmm `ident` | AGPL-3.0 (API) | yes | Rust | 412 | active | Signal identification channel (bandwidth, interval, threshold) with fixtures | `ident/fixtures.rs` | read: compare its classes and fixtures with Identify |
| GitHub topic "baudrate" | — | — | — | — | — | serial-port tools | — | not relevant |

---

#### Top finds (not already in the survey)

| # | Repo | Why | Effort |
|---|---|---|---|
| 1 | Newspicel/sdrmm (AGPL-3.0, Rust) | Same licence and language. **DVB-T2 receive chain + DVB LDPC tables**, DRM cell maps/MLC, FST4/FST4W, Q65, MSK144, JT65/JT9, DAB packet mode/MOT, PAL transform chroma, WEFAX phasing, all copyable. Synthetic-tested only, so check each piece on a real recording | L in all; M per piece (T2 first) |
| 2 | mx4/gnss-rcv (MIT, Rust) | Its `resources/manifest.json` lists about 20 real GNSS recordings. **The ION RTL-SDR `uint8` L1 file (245 MB) fits `tests/capture.rs` as-is.** Also multi-format IQ readers and a GPS+Galileo Rust receiver to compare with | S |
| 3 | diddy-boy/OFFgrid-SDR (GPL-3.0+) | Shows **libxaac (Apache-2.0)** as a working xHE-AAC decoder for DRM; closes the drm `shortcut`. DRM+ checked on real air | M |
| 4 | rtmrtmrtmrtm/ft8mon (MIT) | `osd.cc`: a permissive OSD for FT8's LDPC(174,91), the missing piece of `crates/ft8` | S |
| 5 | e04/ft8ts (GPL-3.0, TS) | Readable WSJT-X 3.0.1 port with **a7 + AP decoding** and depth levels; ships the WSJT-X FT8/FT4 sample WAVs | M |
| 6 | jasonherald/slowrx.rs (MIT, Rust) | slowrx in Rust, validated on the **ARISS real SSTV corpus**: a ready real-audio test set and slant/FSK-ID code | S |
| 7 | jopohl/urh `AutoInterpretation.py` (GPL-3.0) | Auto-detects ASK/FSK/PSK and samples per symbol from a burst, so Identify can go from an unknown burst to bits | M |
| 8 | kkonradpl/librdsparser (LGPL-2.1+) | Progressive PS/RT text correction, ECC country names, RBDS PTY table | S |
| 9 | wojlin/WEFAX (MIT) | Fax at 60–240 LPM with both IOCs: removes the 120-LPM `shortcut` | S |
| 10 | kFYatek/color_modem (Unlicense) | Small 3D-comb PAL decoder that may be ported freely; better colour than a notch | S |
| 11 | Algafix/OSNMA (EUPL-1.2) | Real Galileo I/NAV `.sbf` recordings to test the planned galileo-osnma integration | S |
| 12 | TorchDSP/torchsig (MIT) | Labelled 50+-modulation signal generator, to score Identify's classifier | M |
| 13 | igorauad/gr-dvbs2rx (GPL-3.0) | Complete DVB-S2 receiver; the QO-100 DATV gap is now closed by plugins/channels/datv, so a second reference only | L |
| 14 | codyd51/gypsum (MIT) | 12.7 GiB real RTL-SDR GPS capture (release asset) and a from-scratch write-up | S (test data) |
| 15 | nlsfi/FGI-GSRx (GPL-3.0) | Multi-GNSS receiver with BeiDou, NavIC and OSNMA, plus a raw I/NAV sample; a second reference for B1I | M |

Also worth noting:
- **Dream has moved to github.com/Drm-tools/dream.** Update the survey link.
- **wxsat:** the survey's top action (NRZ-M + 80k) is already done in the code.
