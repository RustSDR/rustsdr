# Third-party software and data in this repository

Every piece of code, table or data in this repository that comes from another project is listed here: what it
is, where it is, and its license. RustSDR as a whole is distributed under the AGPL-3.0-only; each piece below
keeps its own license and copyright notice as well.

Libraries that Cargo downloads at build time are not in the repository and are not listed here: CI checks their
licenses with `cargo deny check licenses` ([deny.toml](deny.toml)). Sources that were only read (standards,
manuals, other projects' code) are logged in [KNOWLEDGE.md § Provenance](KNOWLEDGE.md#provenance).

| Software or data | Version | License | Where in this repo | What it is used for | Changes |
|---|---|---|---|---|---|
| [FAAD2](https://github.com/knik0/faad2), © M. Bakker, Nero AG and contributors | 2.11.4 | GPL-2.0-or-later | `adapters/aac/faad2/` (license in `COPYING`) | AAC / HE-AAC audio for DAB+ and DRM | None; built with `cc`, with `DRM_SUPPORT` defined |
| [JS8Call](https://github.com/js8call/js8call), © Jordan Sherer (KN4CRD) and contributors | a7ff1be0b389 | GPL-3.0 | `crates/js8/data/jsc.txt`, `crates/js8/data/ldpc_gen.txt`, `crates/js8/data/ldpc_check.txt` | JS8 text-compression dictionary and LDPC tables (protocol data) | Converted to plain text |
| FT4/FT8 protocol files (`generator.dat`, `parity.dat`), Joe Taylor (K1JT), Steve Franke (K9AN), Bill Somerville (G4WJS) | the paper's reference archive `ft4_ft8_protocols.tgz` | Public domain (paper § 9) | `crates/ft8/data/generator.txt`, `crates/ft8/data/parity.txt` | FT8 LDPC(174,91) code | Converted to plain text |
| [rtl_433](https://github.com/merbanan/rtl_433), © Benjamin Larsson and contributors | 9abb1f4 | GPL-2.0-or-later | Sample payloads in `docs/specs/tpms.md` and the tests in `plugins/channels/ism/src/tpms.rs` | Test vectors for the tyre-pressure sensor decoders | Payloads only, from the device files' comments |
| [RS radiosonde decoders](https://github.com/rs1729/RS) (zilog80), field notes `imet/imet54.txt` | a696210 | GPL-3.0 | One iMet-54 frame in `docs/specs/sonde.md` and the tests in `plugins/channels/sonde/src/imet54.rs` | Test vector for the iMet-54 decoder | Zero-padded |
| [RS radiosonde decoders](https://github.com/rs1729/RS) (zilog80), `demod/mod/rs41mod.c`, `demod/mod/demod_mod.c` | master | GPL-3.0 | `plugins/channels/sonde/src/lib.rs` (RS41) | Reed-Solomon codeword layout (`rs41_ecc`), regular and extended frame lengths (`frametype`), temperature formula (`get_T`), header search with up to 4 wrong bits, frequency offset taken from the frame | Ported to Rust onto RustSDR's own Reed-Solomon decoder (`sdr-dsp`) |
| [meteor_decode](https://github.com/dbdexter-dev/meteor_decode), © dbdexter-dev, `deinterleave/deinterleave.c`, `deinterleave/deinterleave.h` | e7ca456 | MIT | `plugins/channels/wxsat/src/lrpt.rs` (`Deint`) | Meteor-M 80k mode: sync marker 0x27 every 80 soft bits, 36-branch convolutional deinterleaver | Ported to Rust on floats; the marker search also covers the mirror and OQPSK pairing |
| [SatDump](https://github.com/SatDump/SatDump), © Aang23 and contributors, `plugins/meteor_support/meteor/module_meteor_lrpt_decoder.cpp` | 9fee079 | GPL-3.0 | The test `asm_templates_match_satdump_sync_words` in `plugins/channels/wxsat/src/fec.rs` | Encoded Meteor sync words, plain and NRZ-M, as test vectors | Constants only |
| [osmo-tetra](https://gitea.osmocom.org/tetra-sdr/osmo-tetra), © Harald Welte, Holger Hans Peter Freyther | e0f1dc95be43 | AGPL-3.0-or-later | `plugins/channels/tetra/src/burst.rs`, `coding.rs`, `pdu.rs` | TETRA training sequences, burst layouts and phase-adjustment ranges (`src/phy/tetra_burst.c`, `tetra_burst_sync.c`); CRC-16, mother-code generators, rate 2/3 puncturing, block interleaver, scrambler and seed, Reed-Muller (30,14) generator and the block table (`src/lower_mac/`); SYSINFO, ACCESS-ASSIGN, MAC-RESOURCE, channel allocation and LLC layouts (`src/tetra_mac_pdu.c`, `tetra_upper_mac.c`, `tetra_llc_pdu.c`) | Ported to Rust; soft-decision decoding on RustSDR's own Viterbi; nearest-codeword AACH decoding added |
| [dsd-neo](https://github.com/arancormonk/dsd-neo), © the dsd-neo contributors | 9e8f708709d5 | GPL-3.0-or-later (`dsd_gps.c`: ISC) | `plugins/channels/tetra/src/pdu.rs` | TETRA CMCE field layouts of D-SETUP, D-TX GRANTED, D-RELEASE, D-STATUS and D-SDS-DATA, the SDS-TL header and the LIP short location report (`src/protocol/tetra/tetra_mle.c`, `src/core/gps/dsd_gps.c`) | Ported to Rust; only the fields RustSDR shows are read |
| [redsea](https://github.com/windytan/redsea), © Oona Räisänen | b16943e | MIT (repository `LICENSE`; ISC-style notice in the file headers) | `crates/sdr-dsp/src/rds.rs` | RDS G0 character table, RBDS programme type names, extended country code table, RadioText+ content types, AF list rules (methods A and B), group 1A/3A/10A/14/15A layouts; the hex group test vectors from `test/components-hex.cc` | Ported to Rust; country codes written out as country names; D1/F read as Nigeria where redsea has "bg" |
| [multimon-ng](https://github.com/EliasOenal/multimon-ng), © Free Software Foundation, Craig Shelley, Vasyl Samoilov, Thomas Sailer, Elias Oenal and contributors, `demod_flex_next.c`, `pocsag.c` | 4b396ad | GPL-3.0-or-later (`demod_flex_next.c`), GPL-2.0-or-later (`pocsag.c`) | `plugins/channels/pager/src/flex.rs`, `guess` in `plugins/channels/pager/src/lib.rs` | FLEX symbol clock and slicer, Sync 1 codes and marker, FIW, phase layout per mode, block/address/vector fields, long-address sets, message types, fragment reassembly, K and signature checks; POCSAG numeric/alpha content scores | Ported to Rust; the DC level and 4-level threshold come from the balanced Sync 1 word instead of a 10 ms filter; group lists, the second slicer, Sync 2 alignment, duplicate merging and network time not ported |
| [SDRangel](https://github.com/f4exb/sdrangel) `modemdrm/` (`drmparameters`, `drmcellmap`, `drmconvolutional`, `drminterleaver`, `drmbitutils`, `drmfac`, `drmsdc`, `drmmsc`, `drmaudioframing`), © Jon Beniston, M7RCE | 9ce4cfd | GPL-3.0-or-later | `plugins/channels/drm/src/modes.rs`, `fec.rs`, `frame.rs`, `ofdm.rs` | DRM cell tables (references, FAC, SDC, MSC capacity), puncturing patterns, interleavers, QAM mapping, multilevel coding, FAC/SDC/MSC layouts, AAC super frame | Ported to Rust; own sync, channel estimate and Viterbi; audio stays on faad2 (SDRangel's FDK-AAC path not used) |
| [dec406](https://github.com/moricef/dec406), © Fabrice Morel, `tests/test_result.c` | 43cd172 | MIT | Six beacon frames in the tests in `plugins/channels/sarsat/src/message.rs` | Test vectors for the 406 MHz beacon decoder | Frames only, with the expected values from the same tests |
| [SDRTrunk](https://github.com/DSheirer/sdrtrunk), © Dennis Sheirer | d7fb611 | GPL-3.0-or-later | `plugins/channels/dmr/src/trunk_dmr.rs`, `dmr.rs` (vendor voice LCs), `lrrp.rs` | DMR vendor layouts (Capacity Plus site status and rest channel, Connect Plus grants, XPT Short LC, Motorola, Capacity Max and Hytera voice LCs), the Motorola LRRP token table, the ETSI LIP short and long location reports; test vectors from `LRRPPacketTest`, `LipTest` and `LCMessageFactoryTest` | Ported to Rust; LIP read from the PDU type (UDP 5017 has no protocol identifier octet) |

| [SDRTrunk](https://github.com/DSheirer/sdrtrunk), © Dennis Sheirer | d7fb611 | GPL-3.0-or-later (`edac/Hamming10.java` has no header: the repository's GPL-3.0) | `plugins/channels/dmr/src/dmr.rs`, `fec.rs`, `p25.rs` | DMR rate 1 data layout, the CRC-9 vectors of `ConfirmedDataBlockCRCTest`, the rate ¾ and P25 rate ½ trellis tables and P25 Hamming (10,6) as test references, the Motorola and L3Harris TSBK and Capacity Max CSBK names, the rule of `DMRCrcMaskManager` that a block with a non-standard checksum is read once it repeats | Ported to Rust; our tables already matched; the checksum rule keys on the whole block instead of opcode and residual |
| [MMDVMHost](https://github.com/g4klx/MMDVMHost), © Jonathan Naylor G4KLX and contributors | 0b8f573 | GPL-2.0-or-later | `plugins/channels/dmr/src/dmr.rs` (`csbk`) | DMR CSBK opcodes and ID positions for call alert, radio check, NACK, emergency, acknowledge and maintenance | Ported to Rust |
| [p25.rs](https://github.com/kchmck/p25.rs), © Mick Koch | a96c564 | MIT | Tests in `plugins/channels/dmr/src/p25.rs` and `fec.rs` | Rate ½ and ¾ trellis encoder test vectors | Ported to Rust tests |
## Adding to this list

Code or data from another project may be used when its license is compatible with AGPL-3.0-only:

- **Yes:** AGPL-3.0, GPL-3.0 and GPL-3.0-or-later, GPL-2.0-or-later, LGPL-2.1 and later, LGPL-3.0, MPL-2.0,
  Apache-2.0, MIT, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, BSL-1.0, Unlicense, CC0 and public domain.
- **No:** GPL-2.0-only, non-commercial or no-derivatives licenses (CC BY-NC, CC BY-ND), "source available"
  licenses, code without any license, and leaked or proprietary code.
- **Never** patents: designs come from standards, published papers and textbooks, not from patent documents.

When something is copied, ported or translated (code, tables, test data), in the same change:

1. Add a row above: name with authors, the version or commit, the license, the path in this repo, the use and any
   changes.
2. Keep the original copyright and license notice in the copied files, or at the top of the Rust file that
   ports them (`// Ported from <project> <file> (<license>), © <authors>.`).
3. Add the source to [KNOWLEDGE.md § Provenance](KNOWLEDGE.md#provenance).
