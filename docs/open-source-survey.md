# Open-source survey: RustSDR's decoders against the open-source decoders for the same signals

For every RustSDR decoder, this lists the open-source software that decodes the same signals, its license and
whether RustSDR may use it, what it has that RustSDR lacks, the real recordings it publishes, and what to do. It also
lists the radio signals open-source software decodes that RustSDR does not yet. It is a map for the work ahead: nothing
here has been ported yet.

- **Licenses.** Code may be ported only from projects whose license is compatible with AGPL-3.0-only (see
  [THIRD_PARTY.md](../THIRD_PARTY.md), which also says how a port is recorded). "AGPL-OK" in the tables says so per
  project; licenses were checked with the GitHub API and, where it could not tell (or said only "GPL-2.0"), in the
  LICENSE file and source headers. Some projects mix licenses file by file: MMDVMHost has ten GPL-2.0-only files
  (among them `DMRSlot.cpp`, `DMRTA.cpp`, `DMRTrellis.cpp`, `YSFPayload.cpp`, `P25Trellis.cpp`) that must not be used.
- **Recordings** without a license are used locally to test, never committed.
- **Excluded** whatever another project does: proprietary codecs (HD Radio audio, ProVoice, PACTOR II–IV, VARA,
  CLOVER, …), transmitting (see [TRANSMISSION.md](../TRANSMISSION.md)), decryption without the user's own key (also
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

| Decoder | First thing to do | Source |
|---|---|---|
| wxsat | Meteor-M N2-3/N2-4 send NRZ-M (differential) OQPSK; the receiver has no differential decoding, so it most likely never locks on a real pass. Add it and the 80k mode | meteor_decode (MIT), SatDump (GPL-3.0) |
| drm | Replace the stand-in tables with the real ES 201 980 tables, coding and interleaving; test on Dream's on-air recordings | SDRangel `modemdrm` (GPL-3.0-or-later) |
| tetra | Real physical-layer and coding tables in place of the placeholders | osmo-tetra (AGPL-3.0) |
| digital | Run every protocol on real IQ files; BER and RSSI per call, missing CSBK names | dsd-neo recordings (GPL-3.0+), MMDVMHost or-later files |
| ft8 / wspr / js8 | Run the published real WAVs; stronger FT8 decoding (OSD, a-priori) | ft8_lib (MIT), WSJT-X samples, mfsk-core (GPL-3.0) |
| aprs | Several slicers in parallel and bit-flip retry; 9600 baud and FX.25 | Dire Wolf (GPL-2.0-or-later) |
| ism | 868 MHz FSK weather sensors, then the common 433 MHz weather stations, each checked on rtl_433_tests (local only) | rtl_433 (GPL-2.0-or-later) |
| rds | AF list, PTYN, EON, RT+, long PS, full character table, test vectors | redsea (MIT) |
| pager | FLEX from the newer multimon-ng demodulator; real P2000 and POCSAG recordings | multimon-ng (GPL-3.0+) |
| adsb | First real test on `modes1.bin`; Comm-B EHS registers (mandatory in Europe), surface positions | antirez dump1090 (BSD-3), xng (MIT/Apache-2.0), pyModeS (GPL-3.0) |
| ais | Several sampling phases / MLSE; more message types | AIS-catcher (GPL-3.0), xng |
| dvbt | Check on real captures; DVB-T2 (Denmark's only terrestrial TV) | SDRangel `modemdvb` (GPL-3.0) |
| gnss | First real recording; Galileo OSNMA; SBAS/EGNOS | PocketSDR (BSD-2), galileo-osnma (Apache-2.0) |

**Missing decoders, most worth adding** (by value for a listener in Denmark, then effort):

| Signal | Effort | Receiver | Source |
|---|---|---|---|
| DVB-T2 | L | HackRF | SDRangel (GPL-3.0) |
| LoRa APRS (433.775 MHz) | S | RTL-SDR | existing LoRa + APRS decoders |
| LTE cell info (PCI, MIB; SIB1 with a HackRF) | M | RTL-SDR / HackRF | srsRAN 4G, LTE-Cell-Scanner (AGPL-3.0) |
| PSK31/63 and the fldigi modes (Olivia, MFSK, Thor, Hell, …) | M | RTL-SDR + HF | fldigi (GPL-3.0), sdroxide (GPL-3.0) |
| HFDL | M | HF | dumphfdl (GPL-3.0), xng |
| Cubesat telemetry (AX.25 9k6, GMSK/BPSK) | M | RTL-SDR | gr-satellites (GPL-3.0), satnogs-decoders (AGPL-3.0) |
| COSPAS-SARSAT 406 MHz beacons | S | RTL-SDR | dec406 (MIT) |
| Inmarsat aero | M | RTL-SDR + L-band | JAERO (MIT), xng |
| DAB data services (SPI/EPG, Journaline, TII) | M | RTL-SDR | SDRangel (GPL-3.0) |
| MDC1200 / FleetSync, then MPT1327 | S–M | RTL-SDR | SDRTrunk (GPL-3.0) |
| DVB-S/S2 DATV on QO-100 | L | LNB + RTL-SDR | SDRangel, leandvb (GPL-3.0) |
| VOR/ILS | M | RTL-SDR | SDRangel (GPL-3.0) |
| More WSJT modes (FST4W, Q65, MSK144, JT65/JT9) | M | RTL-SDR + HF | WSJT-X / mfsk-core (GPL-3.0) |
| Wi-Fi beacons from IQ | M | HackRF | FutureSDR (Apache-2.0) |
| BLE sensor adverts (BTHome, Xiaomi, Govee) | S | existing BLE | BTHome (MIT) |

The full tables follow, group by group. Projects that were read are logged in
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
Our decoder: 1090 MHz PPM at 8 MS/s internally, CRC-24 with 1-bit repair (DF17/18 only), DF4/5/20/21 altitude and squawk,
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

### acars — ACARS & VDL2
Our decoder: ACARS (AM MSK 2400 bit/s, ARINC 618 blocks, multi-block join) and VDL2 (D8PSK, header FEC, RS, AVLC).
Only ACARS carried over AVLC is shown; XID and X.25/ATN frames are skipped. One channel per instance. Two parts are
unconfirmed on air, by the code's own `shortcut:` notes: the VDL2 scrambler tap placement and the ACARS CRC bit
order/initial value. Positions are not taken from the message text.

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

---

### Missing decoders in this area

The NAVTEX presets for 490 and 4209.5 kHz already exist, so they are not missing. The HF DSC presets are missing, but that
needs only config.

| Signal | Band | Best open-source source (license) | Effort S/M/L | Value H/M/L | RTL-SDR can receive? | Notes / EXCLUDED reason |
|---|---|---|---|---|---|---|
| Mode S EHS / Comm-B (BDS 4,0/5,0/6,0) | 1090 MHz | pyModeS (GPL-3.0), xng (MIT/Apache) | S | H | yes | Not a new decoder: an extension of `adsb`. Required in Europe, so most Danish traffic sends it (selected altitude, IAS/Mach, heading, roll) |
| ACARS application layer (ADS-C, CPDLC, MIAM) | VHF/VDL2/HF/satcom | libacars (MIT) | M | H | yes | Extends `acars`. ADS-C gives positions over oceans. CPDLC content falls under the same "do not publish" caution as ACARS |
| HFDL (HF ACARS) | 2.9–22 MHz | dumphfdl (GPL-3.0), xng (MIT/Apache) | L | H | with direct sampling/upconverter (HackRF from 1 MHz) | ARINC 635, M-PSK 300–1800 bit/s. Squitters, aircraft positions, ACARS. Shannon/Reykjavik ground stations reach DK well. Best with several channels at once |
| Inmarsat Aero (P-channel 600/1200/10500) | 1545–1547 MHz | JAERO (MIT, slow), xng (MIT/Apache), DecAero (GPL-3.0, Rust) | M–L | H | yes (same patch + LNA as STD-C) | ACARS/ADS-C over satellite. Fits the existing STD-C front end. C-channel voice (AMBE) is **EXCLUDED**: private cockpit calls, the same scope rule as STD-C addressed traffic. The encrypted correction carriers are EXCLUDED |
| COSPAS-SARSAT 406 MHz beacons (ELT/EPIRB/PLB, 1st + 2nd gen) | 406.0–406.1 MHz | moricef/dec406 (MIT), xng (MIT/Apache) | M | M | yes | Beacon ID, country, position. Real alerts are rare. Real bursts: sigidwiki `Epirbsignal.zip`, dec406's F4MLV SGB recordings (MIT repo). Next to the sonde band |
| VOR bearing / ILS DDM + Morse ident | 108–118 MHz (GS 329–335) | SDRangel `demodvor`/`demodils` (GPL-3.0), martinber/vor-python-decoder (MIT, stale), asgaut/dumpils (MIT, stale), xng navaid (MIT/Apache) | S–M | M | yes | Radial from the station. Fun with the map. TLeconte/vortrack is GPL-2.0-only (LICENSE file, no header): **not** usable |
| SELCAL | HF aero (Shanwick) + VHF AM | SDRangel `demodselcal` (GPL-3.0), techn0mad/selcald (BSD-3, active) | S | L | VHF yes; HF needs direct sampling | Two simultaneous tone pairs from 16 tones. Reuse `crates/sdr-dsp/src/selcall.rs` Goertzel style. Already in TODO |
| AIS ASM / VDES ASM channels | 161.950/162.050 MHz + types 6/8 | pyais (MIT), libais (Apache-2.0), xng `vdes` (MIT/Apache) | S (types 6/8) / M (VDES) | M / L | yes | Met/hydro and area notices from coast stations. VDES has few transmitters so far |
| AIS long-range (type 27 on ch 75/76) | 156.775/156.825 MHz | xng (MIT/Apache) | S | L | yes | Mostly for satellites. Ground reception is rare. We already parse type 27 |
| Iridium (ring alerts, IBC, ACARS over SBD) | 1616–1626.5 MHz | gr-iridium (GPL-3.0-or-later, hdr), iridium-toolkit (BSD-2, README), xng (MIT/Apache) | L | M | yes, partly (2.4 MHz of the 10.5 MHz band; patch + LNA) | Satellite positions and ACARS only. Voice, pager/SMS, GSM IMSI/TMSI and IP data are **EXCLUDED**: private personal communications, and xng's credential recovery must never be ported |
| DME / TACAN pulse pairs + ident | 962–1213 MHz | xng (MIT/Apache) | M | L | yes | Pair rate and Morse ident |
| Mode A/C (SSR replies) | 1090 MHz | dump1090-fa (GPL-2.0-or-later) | S | L | yes | Squawk and altitude from old transponders, without an address |
| Mode S uplink | 1030 MHz | pyModeS `uplink` (GPL-3.0) | S | L | yes | Radar interrogations and TCAS |
| ADS-L (EASA SRD860) | 868.2/868.4/869.525 MHz | xng (MIT/Apache, synthetic only) | M | M | yes | Gliders and GA in Europe. It uses the published standard's own XXTEA step, not a user secret: check against the "own keys only" rule before porting |
| FLARM | 868 MHz | none open (OGN's receiver is a closed binary) | — | — | — | **EXCLUDED**: proprietary scrambled protocol, no user key |
| UAT 978 MHz (ADS-B + FIS-B) | 978 MHz | flightaware/dump978 (BSD-2, active; `sample-data.txt.gz`), xng (MIT/Apache) | M | L | yes | US only: no UAT in Europe |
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

#### DMR and Pi-Star (MMDVMHost, MMDVM firmware, Pi-Star dashboard)

Pi-Star is a Raspberry Pi image built around **MMDVMHost**, with the **MMDVM firmware** doing the demodulation on
the modem board. DMRGateway, YSFGateway, DAPNET/POCSAG transmit and all network linking are hotspot/gateway features
and are **EXCLUDED** (RustSDR is receive-only). What follows is the receive side only.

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
| CSBK | names UU_V_REQ, UU_ANS_RSP, preamble (data/voice + blocks to follow), NACK, **Call Alert, Call Alert Ack, Radio Check req/ack, Call Emergency, ACKU, MAINT**; grants only to send them | names 6 opcodes plus all trunking ones | **yes: the bold names**, ~20 lines |
| Data header | DPF, blocks; payload only forwarded | full: UDT, short data, rate ½/¾, confirmed, IP/UDP, LRRP, TMS, NMEA | no, ours is ahead |
| Rate 1 data (DT 10) | defined, forwarded | not decoded (shortcut) | use DSD-FME `dmr_block.c` instead |
| Rate ¾ trellis | `DMRTrellis.cpp` (**GPL-2.0-only**) | yes (own) | no |
| PI header (privacy) | passes it on | flags encrypted, but does not show the algorithm or key ID | small: show ALG and KID like P25 phase 2 (metadata, never a key) |
| **BER per call** | yes: AMBE FEC regenerated and corrected bits counted (`AMBEFEC.cpp`, or-later); "end of voice transmission … 3.2 seconds, BER: 0.4%" | no; the vocoder already returns the error count per frame (`et`), but nothing sums it | **yes, S** |
| **RSSI per call** | min/max/avg dBm via a calibration table | no per-call level | **yes, S** (channel power at call end) |
| Radio ID → callsign/name | DMRIds.dat (RadioID) | yes (RadioID download, Directory, DSD+ import) | no |
| D-Star slow data (text, DPRS/GPS) | yes (`DStarSlowData.cpp`, or-later) | yes | no |
| YSF FICH / GPS in DT frames | FICH yes; GPS is in YSFGateway `GPS.cpp` (or-later) | FICH yes; **no YSF GPS or data** (shortcut) | **yes: port `YSFClients/YSFGateway/GPS.cpp`** |
| NXDN data (UDCH) | yes (`NXDNUDCH.cpp`, or-later) | not decoded (shortcut) | yes |
| P25 HDU/LDU/TSDU FEC | yes (`P25Data.cpp`, `P25Utils.cpp`, or-later) | yes, but tables from memory | use it to check our tables |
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
| MDC1200 / FleetSync II / Tait 1200 (FFSK ID bursts) | VHF/UHF analog business channels | SDRTrunk (GPL-3.0+), GopherTrunk (Apache-2.0) | S | M | yes | One shared 1200 Bd FFSK modem; shows unit IDs, emergency, status on analog channels |
| MPT1327 trunking | VHF/UHF (e.g. 160–170, 410–430 MHz) | multimon-ng `demod_mpt1327.c` (GPL-2.0+, with 44 kB unit tests), SDRTrunk (GPL-3.0+), GopherTrunk (Apache-2.0) | S–M | M | yes | Same FFSK modem; still used in parts of Europe, Asia and Australia; control channel plus analog voice follow |
| DMR Capacity Max | 400–470 MHz | dsd-neo (GPL-3.0+), GopherTrunk (Apache-2.0) | M | M | yes | Already listed as "not covered" in `docs/specs/trunking.md`; used by European utilities and ports |
| TETRA DMO (direct mode) | 380–400 MHz | dsd-neo (GPL-3.0+), GopherTrunk (Apache-2.0, experimental) | M | L | yes | Needs a working TMO first; mostly encrypted in DK |
| FMS (German BOS status) | 4 m / 2 m BOS | multimon-ng `fms.c` (GPL-2.0+) | S | L | yes | Mostly replaced by TETRA; heard near the German border |
| TR-BOS DUALTONE (siren alarm) | 4 m / 2 m BOS | multimon-ng `demod_dualtone.c` (GPL-2.0+) | S | L | yes | Small add to `tones` |
| Two-tone sequential paging (Quick Call II etc.) | VHF fire paging (US) | GopherTrunk `toneout` (Apache-2.0) | S | L | yes | Small add to `tones` |
| More selcall sets (CCITT, EURO, NATEL, VDEW, MODAT) | VHF/UHF | tone tables from public descriptions; none in multimon-ng | S | L | yes | Table rows in `sdr-dsp/selcall.rs` |
| Golay / GSC pager | VHF/UHF (US legacy) | multimon-ng `demod_gsc.c` (GPL-2.0+) | S | L | yes | Real captures in multimon-ng `test/samples/gsc_*.flac` |
| EAS / SAME | 162.40–162.55 MHz NOAA (US/Canada) | **sameold (Apache-2.0, Rust crate)**, multimon-ng `demod_eas.c` (GPL-2.0+) | S | L (H for US users) | yes | Not on air in DK; a Rust crate exists |
| Motorola Type II / SmartZone | 800/900 MHz (US) | OP25 `tk_smartnet.py` (GPL-3.0+), SDRTrunk, GopherTrunk (Apache-2.0) | M | L | yes | No such systems in DK |
| EDACS | 800 MHz (US) | SDRTrunk (GPL-3.0+), GopherTrunk (Apache-2.0) | M | L | yes | Avoid dsd-neo `edacs-bch3.c` (non-commercial). ProVoice voice is **EXCLUDED** (proprietary codec) |
| LTR / LTR-Net / Passport | 450–512, 800 MHz (US) | SDRTrunk (GPL-3.0+), GopherTrunk (Apache-2.0) | S–M | L | yes | Sub-audible 300 Bd data |
| dPMR Mode 3 trunking | 446 MHz / business UHF | GopherTrunk (Apache-2.0) | M | L | yes | Rare |
| X2-TDMA | UHF (legacy) | DSD-FME `x2tdma_*.c` (ISC header) | S | L | yes | Obsolete DMR predecessor |
| P25 LSM/CQPSK simulcast, H-D8PSK phase 2 | 700/800 MHz (US) | OP25 (GPL-3.0+), dsd-neo fixtures `p25p1_cqpsk_*.iq` | M | L | yes | No P25 in DK; for US users |
| Tetrapol | 70–80 / 380–400 MHz (FR, CZ, ES, CH) | tetrapol-kit (bare GPL-2.0; Parnoud's GPL-3.0 relicense is doubtful) | L | L | yes | Licence unclear, so facts only; mostly encrypted, so control channel metadata only |
| ERMES pager | 169.4–169.8 MHz | none found | — | L | yes | **EXCLUDED:** no open-source decoder, networks shut down |
| ProVoice (EDACS digital voice) | 800 MHz | — | — | — | yes | **EXCLUDED:** proprietary vocoder |
| Hotspot/gateway features (DMRGateway, YSFGateway, DAPNET TX, network linking) | — | MMDVMHost family | — | — | — | **EXCLUDED:** RustSDR is receive-only |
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
| nccgroup/Sniffle | GPL-3.0 (SPDX) | yes | Python + TI fw | slow | Extended-advert parsing (ADV_EXT_IND, AUX chains), coded PHY (done by TI radio hardware) | pcaps | Use its host-side PDU parsing as a reference for AUX_ADV_IND |
| mikeryan/ice9-bluetooth-sniffer | **GPL-2.0-only** (LICENSE GPL-2.0; src/protocol/bluetooth.c header has no "or later") | **no** | C | active | wideband all-channel channeliser | – | Do not port; ideas from public papers only |
| greatscottgadgets/libbtbb | GPL-2.0-or-later (header lib/src/bluetooth_packet.c) | yes | C | active | LE + BR packet library | – | See BT Classic below |

Verdict: **gaps**. Top port: per-model advert values (BTHome first, then other per-model tables). After that, LE extended
adverts plus coded PHY, built from the Core Spec. That also covers long-range Remote ID.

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

---

### Missing decoders in this area

| Signal | Band | Best open-source source (license) | Effort S/M/L | Value H/M/L | RTL-SDR can receive? | Notes / EXCLUDED reason |
|---|---|---|---|---|---|---|
| 868 MHz FSK weather sensors (LaCrosse IT+, Bresser 5/6/7-in-1, Fine Offset/Ecowitt) | 868.3 MHz | rtl_433 lacrosse_tx35.c, bresser_*.c, fineoffset*.c (GPL-2.0-or-later) | S each, M for the set | H | yes | Our fsk.rs already finds the frames; only the field layouts are missing |
| LoRa APRS | 433.775 MHz | richonguzman/LoRa_APRS_* (GPL-3.0) for framing; our own aprs plugin for TNC2 | S | H | yes | SF12 BW125 CR4/5 sync 0x12: one more LoRa preset, then the existing APRS parser. Very active in EU |
| Somfy RTS (full decode) | 433.42 MHz | rtl_433 somfy_rts.c (GPL-2.0-or-later) | S | H | yes | Show the fixed address and button only, never the rolling counter. Today identify-only |
| Oregon Scientific v2.1/v3, Hideki, Prologue/Rubicson/TFA/Auriol | 433.92 MHz | rtl_433 oregon_scientific.c, hideki.c, prologue.c, … (GPL-2.0-or-later) | M | H | yes | Many cheap EU stations |
| BLE sensor adverts (BTHome, Xiaomi/ATC, Govee, Ruuvi, Inkbird) | 2.4 GHz | bthome-ble (MIT), xiaomi-ble (Apache-2.0) | S–M | H | no (HackRF or OS Bluetooth) | Encrypted MiBeacon/BTHome only with the user's own bindkey |
| wM-Bus mode N (169 MHz): Wize, Italian and French gas meters (GRDF Gazpar, Italgas) | 169.4 MHz | EN 13757-4 (textbook); wmbusmeters link layer (GPL-3.0). No SDR source found | M | M (H in FR/IT) | yes | Mostly encrypted: list meters only, decrypt with the user's key |
| Thread / 6LoWPAN / Matter headers, WirelessHART, ISA100 | 2.4 GHz (802.15.4) | Wireshark dissectors (GPL-2.0-or-later), openthread (BSD-3) | S (PHY exists) | M | no | Payloads are encrypted: headers, PAN and hashed addresses only. Presence per network |
| EnOcean ERP1 | 868.3 MHz (ASK 125 kbps) | rtl_433 enocean_erp1.c (GPL-2.0-or-later); EEP profiles from kipe/enocean (MIT, archived) | S–M | M | yes | Battery-free switches and sensors, common in DE/AT offices |
| HomeMatic BidCoS | 868.3 MHz (FSK 10 kbps) | Homegear-HomeMaticBidCoS (GPL-3.0-or-later with exception), RFFHEM/SIGNALduino (GPL-3.0) | M | M (H in DE) | yes | Whitening plus a published byte scramble (not a key). AES-signed frames show as signed |
| HomeMatic IP | 868.3 MHz | none open for SDR; Homegear has no HmIP | M | M (DE) | yes | AES-CCM payload: header and addresses only (hashed) |
| FS20 / FHT (ELV) | 868.35 MHz | rtl_433 fs20.c (GPL-2.0-or-later) | S | M (DE) | yes | Older German home automation |
| Cavius / Visonic / Yale / Risco / Paradox alarm sensors | 433 / 868 MHz | rtl_433 cavius.c, visonic_powercode.c, yale_hsa.c, risco_agility.c, paradox_magellan.c (GPL-2.0-or-later) | S each | M | yes | Private home status: show as such, no logging by default |
| Energy monitors (Sparsnäs, Efergy, CurrentCost, OWL, ec3k, EMT7110) | 433 / 868 MHz | rtl_433 ikea_sparsnas.c, efergy_*.c, current_cost.c, ec3k.c, esic_emt7110.c (GPL-2.0-or-later) | S each | M | yes | Sparsnäs payload needs the sensor's own ID: user enters it. OWL is on TODO |
| Apator / RADIAN / Arad / Baylan meters | 433 / 868 MHz | rtl_433 apator_metra_*.c, radian.c, … (GPL-2.0-or-later) | S each | M (PL, FR) | yes | – |
| KNX-RF | 868.3 MHz (same PHY as wM-Bus S) | thelsing/knx (GPL-3.0), RF part | M | L–M | yes | Reuses our S1 receiver; different data link (KNX RF 1.1) |
| DJI DroneID | 2.4 / 5.8 GHz, 10 MHz bursts | RUB-SysSec/DroneSecurity (AGPL-3.0), proto17/dji_droneid (MIT) | L | M | no (HackRF) | Opt-in (TODO). Newer DJI links may not carry it in clear |
| BLE extended adverts + coded PHY (also long-range Remote ID) | 2.4 GHz | Bluetooth Core Spec (textbook); Sniffle host parsing (GPL-3.0) | M | M | no | ice9 is GPL-2.0-only: do not use |
| Bluetooth Classic (BR) presence via access codes (LAP) | 2.4 GHz | libbtbb / gr-bluetooth (GPL-2.0-or-later) | M–L | L–M | no | LAP is part of the device address: hashed counts only, no piconet following |
| Sigfox uplink | 868.13 MHz (EU), DBPSK 100 bps | Sigfox public radio specification (doc). Jeija/renard and renard-phy have **no license**: do not port | M | L–M | yes | Device ID, sequence number and payload are clear; the MAC token is shown but not checked |
| LoRaWAN EU868 frames | 867–868.5 MHz, SF7–12 | lora-packet (MIT), TTN lorawan-stack (Apache-2.0) | M–L | M | yes | Needs multi-SF/multi-channel. Payload encrypted: header and FPort only, DevAddr/DevEUI hashed |
| ANT / ANT+ | 2.4 GHz, 1 Mbps GFSK | rtl_433 ant_antplus.c (GPL-2.0-or-later) | S | L | no | Raw pages and the network ID only. Sports sensors |
| 802.11 beacons from the SDR | 2.4 GHz | bastibl/gr-ieee802-11 (GPL-3.0, active) | L | L | no | Wi-Fi monitor-mode adapter already covers this |
| ERT SCM / SCM+ / IDM, Neptune R900 | 902–928 MHz | bemasher/rtlamr (AGPL-3.0), rtl_433 ert_*.c | S | L (North America only) | yes | No EU deployment |
| Insteon, X10 RF | 915 / 310 MHz | rtl_433 insteon.c, x10_rf.c (GPL-2.0-or-later) | S | L | yes | US. X10 is identify-only in our list today |
| Generic "flex" decoder (user-defined OOK/FSK rules) | any | rtl_433 flex.c + 92 conf files (GPL-2.0-or-later) | M | M | yes | Lets users add devices without code |
| Car key fixed IDs (Honda, Ford, Security+, HCS361/362) | 315 / 433 MHz | rtl_433 (GPL-2.0-or-later) | S | L | yes | Fixed serial/button only. Any rolling-code recovery, storage or replay is EXCLUDED |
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
Our decoder: `crates/js8` handles all four submodes (Normal, Fast, Turbo, Slow). Each needs its own channel, because there is no MULTI decode. It uses LDPC BP with four LLR variants and three subtraction passes, and has full directed messaging, inbox and JSC. Per KNOWLEDGE.md it was tested only on black-box vectors from the reference, never on WAV or on-air audio. TODO already lists MULTI, OSD, SIC and JS8 60.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| JS8Call-improved (JS8Call-improved/JS8Call-improved) | GPL-3.0 (API) | yes | C++ | active | MULTI decode, JS8 60, OSD, coherent likelihood, SIC with timing warp, decoder-aided re-demodulation (`JS8_Mode/decoder_aided_redemod.h`, `tools/sic_*`) | `media/tests/*.wav`: 9 files of 360–720 KB, named `{MODE}_{DEPTH}_{EXPECTED_DECODES}`; GPL-3.0 repo, no separate license | **Run these 9 WAVs as a test** (closes TODO §5 "check against real JS8Call"). Write a spec for SIC + coherent likelihood |
| js8call/js8call (original) | GPL-3.0 (API) | yes | C++ | slow | Already the source of our spec | — | None |
| sdroxide `js8` | GPL-3.0-or-later | yes | Rust | active | All four speeds in one channel, built on mfsk-core | — | Optional read for MULTI |

Verdict: **unverified on air.** First use the JS8Call-improved test WAVs with their expected counts, then port MULTI decode and SIC.

### rtty — RTTY (ITA2)
Our decoder: `plugins/channels/fsk/src/rtty.rs` locks onto the strongest tone pair within ±3 kHz. It finds the baud (45.45, 50 or 75), the shift (170, 425, 450 or 850 Hz) and the polarity on its own, and supports a DWD preset. It decodes one signal at a time with no AFC tracking. No on-air check is recorded.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| fldigi (w1hkj, SourceForge 4.2.13) | GPL-3.0-or-later (hdr `src/psk/psk.cxx`; API GPL-3.0) | yes | C++ | active (SF); GitHub mirror slow | Optimal ATC mark/space slicer, AFC, custom baud/shift, KF/raised-cosine filters | — | Reference for the ATC slicer |
| MMTTY (n5ac/mmtty) | LGPL-3.0-or-later (hdr `Main.cpp`; API wrongly says GPL-3.0) | yes | C++ | stale | The standard amateur RTTY demodulator (IIR/FFT/PLL types), AFC, "unshift on space" variants | — | Read its demodulator for a spec |
| csdr-cwskimmer (luarvique) | GPL-3.0 (API) | yes | C++ | active | **RTTY skimmer**: every RTTY signal in the passband at once (used by OpenWebRX+) | — | Port the multi-channel structure (TODO §110 "Skimmers") |
| digirs, sdroxide `rtty.rs` | GPL-3.0 | yes | Rust | active | Same-language RTTY with AFC | — | Optional |

Verdict: **gaps.** The top port is a multi-channel RTTY skimmer from csdr-cwskimmer, with an ATC slicer and AFC from fldigi/MMTTY. No licensed recordings were found; record DWD on 10.1007 MHz.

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
| PSK31/63/125, QPSK, PSKR | HF (14.070, 7.040) | fldigi (GPL-3.0+); digirs (Rust, GPL-3.0); csdr bpsk31 (GPL-3.0) | S–M | H | HF: DS/upconv | Still the most common keyboard mode after FT8; already in TODO §72 |
| FST4W | LF/MF/HF (136 kHz, 474 kHz) | mfsk-core (Rust, GPL-3.0-only); WSJT-X (GPL-3.0) | S (reuses WSPR) | M | DS | WSPR successor on 2200 m / 630 m |
| Q65 | 6 m, EME, VHF scatter | mfsk-core; WSJT-X | M | M | 50 MHz yes | WSJT-X sample folders per sub-mode |
| MSK144 (meteor scatter) | 50.280, 144.360 | mfsk-core; WSJT-X | M | M | yes | `samples/MSK144/*.wav` |
| JT65 / JT9 / FST4 | HF, EME | mfsk-core; WSJT-X | S (with mfsk-core) | L | DS | Old modes; one WSJT-family crate covers them all |
| JTTY | HF | mfsk-core; WSJT-X 3.2 | S | L | DS | New WSJT-X mode |
| PI4 beacons | 50/70/144/432 MHz | sdroxide (GPL-3.0+); public PI4 spec (pi4.info) | M | M | yes | Danish OZ7IGY beacons send PI4: local value |
| CW skimmer | all HF | csdr-cwskimmer (GPL-3.0); ggmorse (MIT) | M | H | yes | See the cw section; TODO §110 |
| RTTY skimmer | HF | csdr-cwskimmer (GPL-3.0) | M | M | yes | See the rtty section |
| AX.25 9600 G3RUH | 70 cm, satellites | Dire Wolf (GPL-2.0+); multimon-ng (GPL-2.0+) | M | M | yes | TODO §73; needs a wider FM channel |
| FX.25 / IL2P | 2 m packet | Dire Wolf (GPL-2.0+) | M | L–M | yes | FX.25 frames already read as AX.25; RS gives better reception |
| HF packet 300 baud | 10.1476 (HF APRS), 14.105 | Dire Wolf; digirs; sdroxide | S | M | DS | Same HDLC layer, different modem. Robust Packet (RPR) is EXCLUDED: proprietary SCS |
| Olivia / Contestia | HF | fldigi (GPL-3.0+); digirs; sdroxide | M | M | DS | Olivia is also used by "Shortwave Radiogram" broadcasts |
| MFSK16/32/64 (+ images) | HF, broadcast | fldigi; digirs; sdroxide | M | M | DS | Shortwave Radiogram sends MFSK32/64 text and images on broadcast frequencies (heard in Europe) |
| THOR / DominoEX / IFKP / FSQ / Throb | HF | fldigi; digirs | M | L | DS | Niche keyboard modes |
| Feld Hell (and FSK Hell variants) | HF | fldigi; sdroxide | S | L | DS | Shown as a scrolling raster, not text |
| MT63 | HF (US emergency comms) | fldigi; hf (DavidGriffith/hf, GPL-2.0+, stale); sdroxide | M | L | DS | |
| FreeDV RADE V1 | 14.236, 7.177 | radae / rade_c (BSD-2); freedv-gui (LGPL-2.1) | L | M | DS | Neural (FARGAN, inside Opus, BSD) needs a big model/runtime; `wav/all_radev1.wav` (0.8 MB) |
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
| Meteor-M N2-3/N2-4 LRPT with NRZ-M (fix to wxsat, not new) | 137.1/137.9 MHz | meteor_decode (MIT), SatDump (GPL-3.0) | S | H | yes | Without it the live Meteor satellites very likely fail. 80k interleaved mode in the same change |
| DVB-T2 receiver | UHF 470–694 MHz | SDRangel demoddvb (GPL-3.0+), gr-dvbs2rx (GPL-3.0), OnAir t2 (GPL-3.0+) | L | H | no (8 MHz; finder only); HackRF yes | Denmark's only terrestrial TV. LDPC/BCH shared with DVB-S2. Output stays `.ts` (no video codec) |
| Cubesat telemetry: AX.25 1k2 AFSK / 9k6 G3RUH FSK, then GMSK/BPSK families (AX100, CCSDS, USP, AO-40 FEC…) | 145.8–146, 435–438 MHz | gr-satellites (GPL-3.0; 423 SatYAML satellite files, ~45 deframer families), satnogs-decoders (AGPL-3.0, GitLab; 173 Kaitai Struct telemetry layouts), gr-satnogs (GPL-3.0+) | M (G3RUH + AX.25 S, families M–L) | H | yes | RustSDR's APRS already has HDLC/AX.25. Test WAVs: daniestevez/satellite-recordings (Unlicense, 94 files, about 82 MB, 48 kHz). The SatNOGS DB transmitter list must be downloaded on request only, never bundled |
| DVB-S/S2 DATV on QO-100 (beacon 10491.5 MHz, 1.5 MS/s DVB-S2) | 10.49 GHz via LNB (IF ~739–749 MHz) | SDRangel demoddvb/demoddatv (GPL-3.0+), leansdr/leandvb (GPL-3.0, stale), gr-dvbs2rx (GPL-3.0), xdsopl/LDPC (0BSD) | L (DVB-S alone M) | H for dish owners | yes for ≤1.5 MS/s with LNB + bias-T (TODO notes 13–18 V); wider needs HackRF | RustSDR already has LNB offset. Shares LDPC/BCH with DVB-T2. DATV-Express and longmynd/Minitiouner are TX or dedicated hardware: not applicable |
| Galileo OSNMA (navigation message authentication) | L1 1575.42 MHz | daniestevez/galileo-osnma (Apache-2.0, Rust) | S | H | yes | Uses the I/NAV we already decode. Public key and Merkle root are downloaded by the user (registration at the GSC). This is verification, not decryption |
| SBAS / EGNOS on L1 | 1575.42 MHz | RTKLIB `sbas.c` (BSD-2), PocketSDR (BSD-2), GNSS-SDR (GPL-3.0) | S–M | M | yes (same capture as GPS) | 250 bps, K=7 Viterbi (already in repo). Integrity and corrections, about metre-level gain |
| BeiDou B1C (1575.42) / B1I (1561.098) | L1 | PocketSDR (BSD-2), GNSS-SDR (GPL-3.0) | M | M | yes | B1C is in the same capture as GPS/Galileo, so it adds satellites without retuning. B1I needs its own capture. TODO already lists B1I |
| GPS L5 / Galileo E5a, GPS L2C | 1176.45 / 1227.6 MHz | PocketSDR (BSD-2), GNSS-SDR (GPL-3.0) | M–L | M | tunes yes; a full 10.23 Mchip/s lobe needs ~20 MS/s (HackRF). Needs an L5-capable antenna | Dual-frequency ionosphere removal |
| GNSS jamming/spoofing indicator | L1 | galmon (GPL-3.0), OnAir gnss_interf (GPL-3.0+) | S–M | M | yes | AGC/noise-floor and C/N0 jumps. Relevant around the Baltic. Not a new decoder |
| Meteor-M HRPT | 1700 MHz, 665.4 kbit/s | SatDump (GPL-3.0), LeanHRPT-Decode/Demod (GPL-3.0+, header read; stale) | M | M | yes at 2.4 MS/s, but needs a tracked dish + LNA | Reuses the RS and CCSDS parts of wxsat. MSU-MR at full 1 km resolution |
| MetOp-B/C AHRPT | 1701.3 MHz, 2.33 Mbit/s QPSK | SatDump (GPL-3.0) | M | M | marginal; HackRF/Airspy better | Tracked dish. Reuses wxsat Viterbi + RS (CCSDS). TODO already lists it |
| FengYun-3 AHRPT/MPT | 1704.5 MHz | SatDump (GPL-3.0) | M–L | L | marginal | Tracked dish |
| NOAA HRPT | 1698/1707 MHz | SatDump, LeanHRPT (GPL-3.0) | M | L | yes | NOAA-15/18/19 are switched off (as the wxsat doc says), so this is for old recordings only |
| GOES-R HRIT/EMWIN | 1694.1 MHz | goestools (BSD-2, slow), SatDump | M | L | yes with dish | Below the horizon from Denmark (GOES-East at 75°W) |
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
| DAB-Radio (williamyang98) | MIT (gh) | YES | C++ | slow | A complete MIT OFDM receiver plus MOT. Its `docs/` folder has the ETSI EN 301 234 (MOT) and TS 101 499 (SlideShow) PDFs that our spec could not fetch | Release raw files are pre-demodulated bits, not IQ | Read the two PDFs to resolve the [unverified] MOT fields |
| fmlist_scan (hayguen) | GPL-3.0 (gh) | YES | Shell / C | active | Headless FM and DAB band logging with TII and RDS (uses the AbracaDABra library) | — | An idea for the scan view only |

Verdict: **unverified on air**. First, decode one real Band III capture (a 2.048 MS/s rtl_sdr recording, in welle.io raw format). Then port TII and three-symbol detection from SDRangel `modemdab`, and DL Plus, packet mode and SPI from `modemdr`.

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

### rds — FM RDS
Our decoder: `crates/sdr-dsp/src/rds.rs` decodes PI, PTY (European table only), TP/TA, PS (0A/0B), RadioText (2A/2B) and CT (4A). It corrects bursts of up to 2 bits. Text is ASCII only: accented letters come out as "?", and RBDS uses the European PTY table. Tests use synthetic groups. A live FM test exists, but no recording is stored, and TODO lists "an RDS PS name" golden IQ as missing.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| redsea (windytan) | MIT (gh) | YES | C++ | active | AF method A and B, ECC/LIC (1A), PIN, PTYN (10A), Long PS (15A), EON (14A), RT+ and other ODAs (3A), enhanced RT (UTF-8), transparent data (5A), **TMC / Alert-C** with location database, RBDS call sign and PTY, the full IEC 62106 charset, BLER, **RDS2** (extra streams) | `test/components-hex.cc` (hex group vectors), `test/resources/rds2.spy`, a mock TMC location database, all MIT. The MPX `.flac` test files are 131 bytes in the tree (probably pointers, not audio) | **Port the group decoders and the charset table** (MIT is easiest), and use the hex vectors as tests |
| RDS Surveyor (ChristopheJacquet/RdsSurveyor) | LGPL-3.0-or-later (gh none; header "Lesser … version 3 … or any later") | YES | Java | active | Most ODAs, TMC with location tables, EON, RT+ | Reads RDS Spy logs | Reference for the ODA list |
| RDS Surveyor 2 (ChristopheJacquet/RdsSurveyor2) | GPL-3.0 (gh) | YES | TypeScript | active | Aims at all RDS and **RDS2** features and many ODAs; RDS Spy, MPX and IQ file playback | Sample-file playback (none checked) | Reference for RDS2 and the `.spy` log format, to use as test input |
| SDRangel BFM demod (`rdsparser`, `rdstmc`) | GPL-3.0-or-later (header) | YES | C++ | active | TMC event text tables (114 kB) | — | Alternative TMC event source |
| gr-rds (bastibl) | GPL-3.0 (gh) | YES | C++ | active | Basic TMC (8A) | — | None beyond redsea |
| fmlist_scan (hayguen) | GPL-3.0 (gh) | YES | Shell | active | FM band scan with RDS logging (uses redsea) | — | Idea for the planned FM/RDS station-list scan |

Verdict: **gaps**. From redsea, port the AF list, ECC, PTYN, EON, RT+, Long PS, the Annex E charset and the RBDS PTY table. TMC comes after that. Its location tables are third-party data and must be downloaded on request, never bundled.

### cellscan — clock calibration from GSM (and LTE)
Our decoder: GSM: FCCH and SCH (BSIC); the offset gives ppm, with CLI band scans of E-GSM, GSM900/850, DCS and PCS. LTE: PSS/SSS cell search at 1.92 MS/s for ppm. Below about 10 dB SNR the LTE search can pick the wrong 200 Hz multiple, and no MIB is decoded. Tests are synthetic only; no stored real capture.

| Project | License (how verified) | AGPL-OK | Lang | Maintained | Has that we lack | Recordings / test vectors | Action |
|---|---|---|---|---|---|---|---|
| kalibrate-rtl (steve-m), kalibrate-hackrf (scateu) | BSD-2-Clause (gh) | YES | C++ | stale | Nothing: FCCH-only ppm, which we already match | — | None |
| LTE-Cell-Scanner (JiaoXianjun fork; original Evrytania) | AGPL-3.0 (gh) | YES | C / C++ | slow (fork) / stale | **PBCH/MIB decoding** (bandwidth, PHICH, SFN, antenna ports from the CRC mask) to confirm a cell; separate carrier and sampling-clock (crystal) correction; LTE-Tracker | Matlab regression `.mat` results only | **Port PBCH/MIB**: a passing MIB CRC confirms the cell and removes the 200 Hz ambiguity |
| srsRAN 4G (srsran/srsRAN_4G) | AGPL-3.0 (gh) | YES | C / C++ | active | `ue_cell_search`, `ue_mib`, the `cell_search` example | **`lib/src/phy/phch/test/signal.1.92M.dat` (76 kB) and `signal.1.92M.amar.dat` (153 kB)**, at the same 1.92 MS/s rate as our LTE path; AGPL | Use them as LTE test vectors now |
| gr-gsm `grgsm_scanner` | GPL-3.0-or-later (SPDX header) | YES | C++ / Python | active | Band scan with ppm | see gsm | — |

Verdict: **complete for GSM; LTE has gaps**. Add PBCH/MIB from LTE-Cell-Scanner or srsRAN, and test with srsRAN's 1.92 MS/s vectors.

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
| LTE cell info: PCI, MIB (bandwidth, SFN) | 700/800/900/1800 MHz | srsRAN 4G `ue_mib` (AGPL-3.0); LTE-Cell-Scanner (AGPL-3.0) | M | H | Yes (MIB needs only the centre 1.08 MHz at 1.92 MS/s; 1800 MHz is near the R820T limit) | Builds on `cellscan/lte.rs`. 2G is closing, so LTE becomes the main cell-identity source |
| LTE SIB1 (MCC/MNC, TAC, cell ID) and SIB12 (EU-Alert public warnings) | same | srsRAN 4G `pdsch_ue` (AGPL-3.0); NG-Scope (AGPL-3.0) as reference only | L | H | **Only for 1.4/3 MHz cells.** 10/20 MHz cells need 15.36/30.72 MS/s, which means a HackRF | Needs PCFICH, PDCCH with SI-RNTI, PDSCH and a turbo decoder. Only SI-RNTI and broadcast; never C-RNTI or paging (as with GSM). LTESniffer and NG-Scope user tracking: EXCLUDED (subscriber data) |
| NB-IoT anchor cell (MIB-NB, PCI) | in LTE bands | srsRAN 4G `cell_search_nbiot` (AGPL-3.0); test `signal_nbiot_*.bin` (15–300 kB) | M | L | Yes (180 kHz) | Cheap once LTE MIB exists |
| 5G NR SSB: PCI, SSB index, MIB | n28 700 MHz, n78 3.5 GHz | srsRAN 4G `sync/ssb.c` + `phch/pbch_nr.c` (AGPL-3.0); py3gpp (AGPL-3.0, active); NR-Scope (AGPL-3.0) for SIB1 | M (SSB + MIB), L (SIB1) | M | Barely: SSB is 3.6 MHz at 15 kHz SCS, which needs at least 3.84 MS/s, so not reliable on RTL-SDR. HackRF yes. n78 is out of RTL range | **Real recordings:** catkira/open5G_rx `tests/` (AGPL-3.0): `763450KHz_7680KSPS_low_gain.sigmf` (22.7 MB), `772850KHz_3840KSPS_low_gain.sigmf` (5.3 MB), `3627MHz_30720KSPS_short.sigmf` (24.6 MB). Also srsRAN `ue_dl_nr_*.dat` (46 kB each). free5GRAN (Apache-2.0, stale) has a cell scanner too. OCUDU (the former srsRAN Project) is a gNB under a BSD-3 variant (GitLab API), transmit side |
| UMTS / WCDMA cell info (scrambling code, BCH) | 900/2100 MHz | No maintained open receiver found; OpenBTS-UMTS (AGPL-3.0, NodeB side) for codes and channel coding | L | L | Partly (5 MHz signal, 2.4 MS/s too narrow for a full decode) | 3G is largely switched off in Denmark and Europe |
| DAB data: SPI/EPG, Journaline, DL Plus, TII, announcements, packet mode | Band III | SDRangel `modemdr` / `modemdab` (GPL-3.0+); AbracaDABra app layer (MIT) | M | M | Yes | Same port as in the dab row. TII names need a transmitter list: download only. TPEG over DAB: no open decoder found |
| RDS ODAs: RT+, EON, AF, ECC, PTYN, Long PS; TMC (Alert-C) | 87.5–108 MHz | redsea (MIT); RDS Surveyor (LGPL-3.0+); SDRangel rdstmc (GPL-3.0+) | S (ODAs), M (TMC) | M | Yes | TMC location tables are third-party data, published per country: download only. Check the Danish table's terms |
| RDS2 (extra subcarriers 66.5 / 71.25 / 76 kHz, logos) | 87.5–108 MHz | redsea (MIT); RDS Surveyor 2 (GPL-3.0) | M | L | Yes | Few stations send it. Needs MPX kept to about 80 kHz |
| DRM+ (mode E, 100 kHz) | VHF bands I–III | SDRangel `modemdrm` (GPL-3.0+) | S once DRM30 real tables are in | L | Yes | No Danish transmitters. Comes almost free with the DRM port |
| xHE-AAC audio (DRM) | HF | FFmpeg native USAC decoder (LGPL-2.1+; verify version) | M | M | n/a | FDK-AAC (used by SDRangel and Dream) is not AGPL-compatible: do not use it |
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
| **GNU Radio** | Flow-graph DSP framework (C++/Python). | GPL-3.0 (gh spdx) | yes | active | Reference blocks: gr-digital (Costas loop, symbol_sync, constellation receiver), gr-dtv (DVB-T receive; DVB-T2 is transmit only there), gr-filter. Out-of-tree modules: **gr-satellites** (GPL-3.0, active; many satellite telemetry formats and FEC), gr-ieee802-11 (above), **gr-lora_sdr** (GPL-3.0, active), **gr-gsm** (spdx NOASSERTION, COPYING is GPL-3.0, header `SPDX GPL-3.0-or-later`, active), gr-rds (GPL-3.0, active), gr-inspector (GPL-3.0, slow; signal detection and OFDM parameter estimation). Recordings: **daniestevez/satellite-recordings** (Unlicense, about 70 MB repo, many satellite IQ and WAV files): good test vectors. | **File formats:** a GNU Radio `.cfile` is headerless interleaved complex float32, which is the same as RustSDR's `cf32`. But `plugins/devices/file/src/lib.rs` maps only `cf32`/`fc32`/`raw`, so `.cfile` currently fails with "unknown IQ format" unless `?fmt=cf32` is added. **SigMF is not read**: the grep finds only `crates/sdr-radar/src/recording.rs`, which writes "SigMF-style fields, not the SigMF schema". | (1) Map `"cfile"` to Cf32 (one line). (2) Read `.sigmf-meta` (core:datatype ci16_le / cf32_le / ci8 / cu8, core:sample_rate, captures[0].core:frequency) with serde_json, which is already a dependency. Effort S, value H: SigMF is the common exchange format (GNU Radio, gqrx's I/Q tool, SDRangel `sigmffilesink`, SigDigger, MATLAB). The spec is CC-BY-SA-4.0 text; implement from the spec. |
| **SDR#** (Airspy SDRSharp) | Windows receiver, closed freeware. | Proprietary | no | active | Feature and UI reference only. Plugins are mostly closed DLLs. A short search found no plugin with a verified compatible license worth porting. Old SDR# sources were reportedly MIT with Ms-RSL DSP parts (unverified, and Ms-RSL is not open source). | None (reference only). |
| **SDRangel** (f4exb) | Rx/Tx SDR suite: 50+ RX and 20+ TX channel plugins plus shared modem libraries. | GPL-3.0 (gh spdx) | yes | active | **Highest-value code source now that code may be read.** See the note below. | Port in the order given in the note. |
| **Matlab Simulink** | Proprietary modelling and simulation. | Proprietary | no | n/a | Interoperability only. MATLAB reads raw binary (fread) and SigMF through community readers, and writes `.mat`. | Use SigMF (cf32_le) as the exchange format; that covers MATLAB too. Skip `.mat`. If ever needed, sigutils `src/sigutils/matfile.c` (LGPL-3.0) is a small MAT v5 writer to port. |
| **Gqrx** (gqrx-sdr) | GNU Radio receiver with one demodulator, RDS, AFSK1200, rigctl remote control and UDP audio. | GPL-3.0 (gh spdx) | yes | active | RustSDR already has RDS (`docs/decoders/rds.md`), AFSK1200/APRS (`plugins/channels/aprs`) and a rigctl server on 7356 (`crates/sdr-rigctl`). Worth porting now that code may be read: **`src/dsp/correct_iq_cc.cpp`** (IQ imbalance / image correction: none found in RustSDR), and the noise blanker and AGC only to compare with RustSDR's own. Gqrx's rigctl extensions (`RDS`, `RECORD`, I/Q record start/stop, `AOS`/`LOS`) are listed as gaps in KNOWLEDGE.md. Its I/Q tool writes SigMF. | Port the IQ correction (S). Add the rigctl RDS and IQ-record verbs (S). Use the SigMF reader above. |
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
bandwidth, envelope variation, OOK pulse and gap clusters, FSK tones and shift, and duty cycle. It estimates a
**symbol rate only from pulse or tone timing**, and its guess is one of OOK, 2-FSK, AM, FM, "FM / PSK (constant
envelope)" or carrier. It has no PSK order, no PSK baud estimate, no constellation or eye view, and no inspector.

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
RustSDR has none of these (checked by grep of `plugins/` and `crates/`):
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

  Meshcore is in RustSDR's demo radio only (grep). Port `modemmeshcore` if wanted.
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
