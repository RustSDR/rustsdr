# Spec: DAB / DAB+ digital radio (Mode I)

- **Spec author:** a spec author (clean room), from public ETSI standards only. The same author implements it:
  allowed here because every source is a public specification (no reference implementation was read).
  No DAB receiver source (welle.io, dablin, qt-dab, SDR-J, odr-mmbtools, gr-dab, …) was consulted.
- **Sources:**
  - ETSI EN 300 401 V2.1.1 (2017-01), DAB system (transmission, FIC/FIG, MSC, coding, PAD, dynamic label).
  - ETSI TS 102 563 V2.1.1 (2017-01), DAB+ audio super frame, Fire code, RS(120,110), PAD in AAC.
  - ETSI TS 103 466 V1.2.1 (2019-09), DAB audio (MPEG-1/2 Layer II): frame syntax, allocation tables 4–6,
    quantisation tables 7–8, scale factors table 1, analysis window table C.1, ScF-CRC and PAD placement.
  - ETSI TS 101 756 V2.4.1 (2020-08), registered tables: charsets (table 1), ASCTy (table 2a), EBU Latin (annex C);
    for MOT: DSCTy (table 2b), user application types (table 16), MOT content types (table 17), ContentName
    charsets (table 19).
  - MOT slideshow: EN 300 401 §5.3.3 (MSC data groups), §6.3.6 (FIG 0/13), §7.4.5.1 (MSC data groups in X-PAD).
    ETSI EN 301 234 V2.1.1 (MOT) and ETSI TS 101 499 V3.1.1 (SlideShow) have now been read; the
    MOT data group, header, parameter and time layouts in that section are checked against them (tags [234]/[499]).
  - Journaline: ETSI TS 102 979 V1.1.1, read: §5 (JML object and content format), §8.1 (DAB transport).
  - Band III block centre frequencies (5A … 13F): Wikipedia "Band III" / "Digital Audio Broadcasting" channel table.
  - AAC: the AudioSpecificConfig layout (object type, sampling-frequency index, channel configuration,
    GASpecificConfig frame-length flag, hierarchical SBR/PS signalling) and the raw_data_block element ids, from
    general knowledge of ISO/IEC 14496-3 as summarised on the MultimediaWiki "MPEG-4 Audio" page. Only needed to
    configure faad2 and to build silent test AUs.
  - faad2 2.11.4: only `include/neaacdec.h` (public API), `README`, `COPYING` and `CMakeLists.txt` (build defines).

## Implementation status
- **Implemented in:** `plugins/channels/dab` (`ofdm.rs`, `fec.rs`, `fic.rs`, `msc.rs`, `mp2.rs`, `dabplus.rs`, `pad.rs`, `mot.rs`, `tii.rs`, `spi.rs`, `tables.rs`, `synth.rs`, `lib.rs`); HE-AAC through `adapters/aac` (vendored faad2 2.11.4, built by `build.rs`; no C build on wasm32). Input from 2.048 MS/s up to 3.2 MS/s, resampled to 2.048 MS/s.
- **Shared code:** RS(120,110) uses the one Reed-Solomon GF(2^8) coder in `crates/sdr-dsp/src/rs.rs` (also DVB-T RS(204,188)); the FIB/PAD/AU/MOT CRC-16 is `crates/sdr-dsp/src/crc.rs`. The rate-1/4 Viterbi and the Fire code stay DAB's own in `fec.rs`; the K = 7 r = 1/2 decoder in `crates/sdr-dsp/src/viterbi.rs` is not used.
- **Done:** transmission frame, PRS, frequency and time interleaving, energy dispersal, convolutional code with EEP and UEP, FIC (FIG 0/0, 0/1, 0/2, 0/3, 0/6, 0/8, 0/10, 0/13, 0/18, 0/19, 0/21, 0/24, 1/0, 1/1), TII (main and sub ID with relative level, `tii.rs`), packet mode (`msc.rs`), MOT directory mode (`mot.rs`), SPI programme information for now/next (`spi.rs`), DL Plus tags (`pad.rs`), MPEG Layer II, DAB+ super frames and AUs to faad2, PAD with dynamic label, and the MOT slideshow (header mode) in X-PAD or in the playing service's own packet-mode sub-channel (FIG 0/13 user application 2), held until its TriggerTime by the ensemble time (FIG 0/10).
- **Not implemented:** packet-mode FEC, a slideshow carried by another service than the playing one, SPI service information (names, logos), compressed MOT directories and bodies, MOT header updates (content type 5).
- **Tests:** `tests.rs`: `mp2_service_through_noise_and_frequency_offset`, `dab_plus_service_at_another_sample_rate` (both also check a `dab_slide`), `conformance`; unit tests `fec::prbs_starts_as_in_table_12`, `fec::crc_and_firecode`, `fec::every_uep_profile_fills_its_sub_channel`, `fec::eep_profiles_fill_their_sub_channels`, `fec::viterbi_round_trip_with_noise_and_puncturing`, `fec::rs_corrects_five_bytes`, `ofdm::interleaver_matches_table_25`, `fic::figs_round_trip`, `fic::data_service_and_service_following_figs`, `fic::character_sets`, `tii::finds_two_transmitters_through_the_demodulator`, `tii::nothing_in_noise`, `tii::patterns_match_table_26`, `msc::packets_join_into_data_groups`, `mot::directory_mode`, `spi::programme_information_now_next`, `pad::dl_plus_tags`; the two service tests also check a `dab_epg` from the synthetic SPI service, `mp2::layer_ii_round_trip_of_a_tone`, `dabplus::super_frame_round_trip_with_byte_errors`, `pad::short_xpad_with_continuation`, `mot::spec_example_bytes`, `mot::segments_reassemble_in_any_order`, `mot::slideshow_in_packet_mode`, `mot::trigger_time_holds_a_slide`; `adapters/aac`: `asc_layouts`, `faad_accepts_every_dab_plus_configuration`.
- **Deviations from this spec:** MOT bodies are kept up to 256 kB, not 50 kB; at most 4 slides wait for their TriggerTime (the oldest is dropped); a slide whose content type is not 2/1 or 2/3 is still shown when its bytes start with a JPEG or PNG signature (see "MOT slideshow", step 5).
- **`shortcut:` limits in the code:**
  - `lib.rs`: packet-mode data for SPI and the playing service's slideshow only, and no reconfiguration handling beyond re-reading FIG 0/1.
  - `mp2.rs`: the encoder's analysis matrix is recomputed per call (only the test modulator uses it).

## Behaviour

### Transmission frame (EN 300 401 §14, mode I)
Elementary period T = 1/2 048 000 s. Frame 196 608 T (96 ms) = null symbol 2 656 T + 76 symbols of 2 552 T
(useful 2 048 T + guard 504 T, guard = cyclic prefix). K = 1 536 carriers, k = −768 … 768 without 0, spacing 1 kHz.
Symbol 1 is the phase reference symbol (PRS); symbols 2–4 carry the FIC, 5–76 the MSC (four CIFs).

PRS: z(1,k) = exp(jπ/2·(h[i][k−k′] + n)). For k in a 32-carrier group the table gives k′ (group start), i, n:

| k from | k′ | i | n | | k from | k′ | i | n |
|---|---|---|---|---|---|---|---|---|
| −768 | −768 | 0 | 1 | | 1 | 1 | 0 | 3 |
| −736 | −736 | 1 | 2 | | 33 | 33 | 3 | 1 |
| −704 | −704 | 2 | 0 | | 65 | 65 | 2 | 1 |
| −672 | −672 | 3 | 1 | | 97 | 97 | 1 | 1 |
| −640 | −640 | 0 | 3 | | 129 | 129 | 0 | 2 |
| −608 | −608 | 1 | 2 | | 161 | 161 | 3 | 2 |
| −576 | −576 | 2 | 2 | | 193 | 193 | 2 | 1 |
| −544 | −544 | 3 | 3 | | 225 | 225 | 1 | 0 |
| −512 | −512 | 0 | 2 | | 257 | 257 | 0 | 2 |
| −480 | −480 | 1 | 1 | | 289 | 289 | 3 | 2 |
| −448 | −448 | 2 | 2 | | 321 | 321 | 2 | 3 |
| −416 | −416 | 3 | 3 | | 353 | 353 | 1 | 3 |
| −384 | −384 | 0 | 1 | | 385 | 385 | 0 | 0 |
| −352 | −352 | 1 | 2 | | 417 | 417 | 3 | 2 |
| −320 | −320 | 2 | 3 | | 449 | 449 | 2 | 1 |
| −288 | −288 | 3 | 3 | | 481 | 481 | 1 | 3 |
| −256 | −256 | 0 | 2 | | 513 | 513 | 0 | 3 |
| −224 | −224 | 1 | 2 | | 545 | 545 | 3 | 3 |
| −192 | −192 | 2 | 2 | | 577 | 577 | 2 | 3 |
| −160 | −160 | 3 | 1 | | 609 | 609 | 1 | 0 |
| −128 | −128 | 0 | 1 | | 641 | 641 | 0 | 3 |
| −96 | −96 | 1 | 3 | | 673 | 673 | 3 | 0 |
| −64 | −64 | 2 | 1 | | 705 | 705 | 2 | 1 |
| −32 | −32 | 3 | 2 | | 737 | 737 | 1 | 1 |

h[i][j] (j = 0…15; j = 16…31 repeats the same 16 values):
h0 = 0 2 0 0 0 0 1 1 2 0 0 0 2 2 1 1; h1 = 0 3 2 3 0 1 3 0 2 1 2 3 2 3 3 0;
h2 = 0 0 0 2 0 2 1 3 2 2 0 2 2 0 1 3; h3 = 0 1 2 1 0 3 3 2 2 3 2 1 2 1 3 2.

QPSK (§14.5): for a symbol's 3 072-bit block p, q(n) = ((1−2p(n)) + j(1−2p(n+1536)))/√2.
Frequency interleaving (§14.6.1): Π(0) = 0, Π(i) = (13·Π(i−1) + 511) mod 2048; keep, in order, the values in
[256, 1792] except 1024: d(n); carrier of q(n) is k = d(n) − 1024. Check: n = 0…12 → k = −513, −14, 329, 692, −733,
13, 680, 273, −36, 43, 85, −432, −318 (the spec's table 25 prints Π(13) as 1076; the recurrence gives 1067).
Differential: z(l,k) = z(l−1,k)·y(l,k) for l = 2…76.

Block partitioning: per frame the four FIC codewords (2 304 bits each, CIF 4r … 4r+3) are concatenated and split into
3 × 3 072 bits for symbols 2, 3, 4. The four CIFs (55 296 bits each) are concatenated and split into 72 × 3 072 bits for
symbols 5…76.

### Energy dispersal (§10)
PRBS x⁹ + x⁵ + 1, all nine stages "1" at the start; first 16 bits 0000 0111 1011 1110. FIC: XOR each 768-bit group
(3 FIBs of one CIF), PRBS restarted per group. MSC: XOR each logical frame of each sub-channel, restarted per frame.
Unused CUs are filled with the PRBS itself.

### Convolutional code (§11)
Mother code rate 1/4, constraint length 7, generators (octal) 133, 171, 145, 133, all-zero start and six zero tail
bits: output u(4i + m) = x(m, i). Puncturing: the first 4I bits are cut into 128-bit blocks, each four 32-bit sub-blocks
punctured with vector V_PI (PI = 1…24, code rate 8/(8+PI)); the 24 tail bits with 1100 1100 1100 1100 1100 1100.
V_PI (table 13; "1" = sent):

| PI | vector | PI | vector |
|---|---|---|---|
| 1 | 1100 1000 1000 1000 1000 1000 1000 1000 | 13 | 1110 1110 1110 1100 1110 1100 1110 1100 |
| 2 | 1100 1000 1000 1000 1100 1000 1000 1000 | 14 | 1110 1110 1110 1100 1110 1110 1110 1100 |
| 3 | 1100 1000 1100 1000 1100 1000 1000 1000 | 15 | 1110 1110 1110 1110 1110 1110 1110 1100 |
| 4 | 1100 1000 1100 1000 1100 1000 1100 1000 | 16 | 1110 1110 1110 1110 1110 1110 1110 1110 |
| 5 | 1100 1100 1100 1000 1100 1000 1100 1000 | 17 | 1111 1110 1110 1110 1110 1110 1110 1110 |
| 6 | 1100 1100 1100 1000 1100 1100 1100 1000 | 18 | 1111 1110 1110 1110 1111 1110 1110 1110 |
| 7 | 1100 1100 1100 1100 1100 1100 1100 1000 | 19 | 1111 1110 1111 1110 1111 1110 1110 1110 |
| 8 | 1100 1100 1100 1100 1100 1100 1100 1100 | 20 | 1111 1110 1111 1110 1111 1110 1111 1110 |
| 9 | 1110 1100 1100 1100 1100 1100 1100 1100 | 21 | 1111 1111 1111 1110 1111 1110 1111 1110 |
| 10 | 1110 1100 1100 1100 1110 1100 1100 1100 | 22 | 1111 1111 1111 1110 1111 1111 1111 1110 |
| 11 | 1110 1100 1110 1100 1110 1100 1100 1100 | 23 | 1111 1111 1111 1111 1111 1111 1111 1110 |
| 12 | 1110 1100 1110 1100 1110 1100 1110 1100 | 24 | 1111 1111 1111 1111 1111 1111 1111 1111 |

FIC (§11.2.1): I = 768; 21 blocks PI 16, 3 blocks PI 15, tail → 2 304 bits.
MSC EEP (§11.3.2), n = bit rate / 8 kbit/s (set A) or / 32 kbit/s (set B), L1 blocks PI1 then L2 blocks PI2:

| level | size (CU) | L1 | L2 | PI1 | PI2 |
|---|---|---|---|---|---|
| 1-A | 12n | 6n−3 | 3 | 24 | 23 |
| 2-A | 8n | 2n−3 (n = 1: 5) | 4n+3 (n = 1: 1) | 14 (n = 1: 13) | 13 (n = 1: 12) |
| 3-A | 6n | 6n−3 | 3 | 8 | 7 |
| 4-A | 4n | 4n−3 | 2n+3 | 3 | 2 |
| 1-B | 27n | 24n−3 | 3 | 10 | 9 |
| 2-B | 21n | 24n−3 | 3 | 6 | 5 |
| 3-B | 18n | 24n−3 | 3 | 4 | 3 |
| 4-B | 15n | 24n−3 | 3 | 2 | 1 |

MSC UEP (§11.3.1): table 15 gives L1…L4, PI1…PI4 and padding bits per (bit rate, level); FIG 0/1 short form gives
an index 0…63 into table 8 (size CU, level, bit rate). Both tables are copied into `tables.rs` verbatim.

### Time interleaving (§12)
Output bit i of CIF r is c(r,i) = b(r − d(i mod 16), i) with d = 0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15
(4-bit bit reversal). A receiver delays bit i by 15 − d and so outputs logical frame r − 15.

### CIF and sub-channels (§13, §6.2.1)
CIF = 864 capacity units (CU) × 64 bits. FIG 0/1 per sub-channel: SubChId (6), start CU (10), short/long (1);
short: table switch (1, must be 0), table index (6); long: option (3: 000 = set A, 001 = set B), level (2: 00 = 1 …),
size in CU (10).

### FIC (§5.2)
FIB = 30 data bytes + CRC-16 (x¹⁶+x¹²+x⁵+1, register preset to all ones, transmitted inverted). FIGs: header
type (3) + length (5); 0xFF ends the FIB. Type 0: C/N, OE, P/D, extension (5).
- FIG 0/0: EId (16), change flags (2), AL (1), CIF count (13), [occurrence change (8)].
- FIG 0/1: sub-channels (above); C/N = 1 is the next configuration (ignored).
- FIG 0/2: per service: SId 16 bits (P/D = 0) or 32 bits, Rfa (1), CAId (3), number of components (4); per
  component 16 bits: TMId (2), then for TMId 00 (stream audio) ASCTy (6), SubChId (6), P/S (1), CA (1).
  ASCTy 0 = DAB (MPEG Layer II), 63 = DAB+ (HE-AAC v2) (TS 101 756 table 2a).
- FIG 1: charset (4), Rfu (1), extension (3), identifier, 16 label bytes, 16-bit short-label flags.
  1/0: ensemble label (identifier = EId); 1/1: programme service label (identifier = 16-bit SId).
  Charsets: 0 = complete EBU Latin (annex C of TS 101 756; 0x0A preferred line break, 0x0B end of headline,
  0x1F preferred word break), 6 = UTF-16 BE, 15 = UTF-8.

### DAB audio (TS 103 466)
One MPEG-1 Layer II frame (48 kHz, 1 152 samples, 24 ms) per logical frame; 24 kHz (MPEG-2 LSF) frames last 48 ms.
Header: sync 0xFFF, ID (1 = 48 kHz MPEG-1, 0 = 24 kHz MPEG-2), layer 10, protection bit 0 (CRC present),
bit-rate index (4), sampling frequency 01, padding 0, private, mode (2), mode extension (2), copyright, original,
emphasis (2); then a 16-bit CRC. Allocation table: 48 kHz single channel ≥ 56 kbit/s (or ≥ 112 kbit/s other modes):
table 4 (sblimit 27, nbal 4×11, 3×12, 2×4); 32/48 kbit/s single (64/96 other): table 5 (sblimit 8); 24 kHz: table 6
(sblimit 30). Scale factors 2·2^(−i/3), i = 0…62. ScFSI 0: three, 1: (0, 2) with 1 = 0, 2: one for all, 3: (0, 2)
with 1 = 2. Quantisation classes and grouping: table 8 (3, 5, 9 levels grouped in 5/7/10-bit codes,
v = x + m·y + m²·z). Requantisation of an m-level code v: (2v + 1)/m − 1 (equivalent to the A, B of table 7 with
the half-step added back), times the scale factor. Synthesis: the standard Layer I/II polyphase filterbank with
the window D(i) = 32·C(i) (C from table C.1).
Frame tail (§5.3.2): … audio data, stuffing, X-PAD (variable), ScF-CRC (2 bytes when < 56 kbit/s per channel at
48 kHz, else 4), F-PAD (last 2 bytes).

### PAD (EN 300 401 §7.4, TS 102 563 §5.4)
F-PAD byte L−1: type (2, 00), X-PAD indicator (2: 00 none, 01 short = 4 bytes, 10 variable), byte-L indicator (4);
byte L: data (6), CI flag (1), Z (1). X-PAD bytes are sent in reverse order (logical first byte nearest the F-PAD).
Contents indicator: short: Rfu (3) + AppTy (5); variable: length code (3: 4, 6, 8, 12, 16, 24, 32, 48 bytes) +
AppTy (5); up to 4 CIs, AppTy 0 ends the list. Without CI the X-PAD continues the previous application with the
previous length. AppTy 1 = data group length, 2/3 = dynamic label start/continuation, 12/13 = MOT.
Dynamic label segment (X-PAD data group): T (1), first/last (2), C (1); C = 0: length − 1 (4), charset (first
segment) or Rfa + SegNum (3), Rfa (4), 1…16 characters; C = 1: command (4: 0001 clear, 0010 DL Plus), field 2,
field 3; then CRC-16 as for FIBs. Up to 8 segments, 128 bytes.
DAB+: the PAD is the first syntactic element of the AU, a data_stream_element (id 4): tag (4), byte-align flag (1),
count (8) [+ esc count (8) when 255], aligned data; the PAD field is X-PAD followed by the two F-PAD bytes.

### DAB+ (TS 102 563)
Sub-channel of 8·s kbit/s (EEP); a super frame is 5 logical frames = 120·s bytes. RS(120,110) over GF(256)
(x⁸+x⁴+x³+x²+1, α = 2, generator ∏ (x + αⁱ), i = 0…9), shortened from RS(255,245); codeword i (i < s) is bytes
i, i + s, i + 2s, … (110 data then 10 parity). Header: Fire code (16, polynomial x¹⁶+x¹⁴+x¹³+x¹²+x¹¹+x⁵+x³+x²+x+1,
register zeroed, over bytes 2…10), rfa, dac_rate (0 = 32 kHz, 1 = 48 kHz), sbr_flag, aac_channel_mode (stereo),
ps_flag, mpeg_surround_config (3); num_aus = 2/3/4/6 for (dac, sbr) = (0,1)/(1,1)/(0,0)/(1,0); au_start 12 bits for
AUs 1…; 4 alignment bits unless num_aus = 3. au_start[0] = 5, 6, 8, 11 for 2, 3, 4, 6 AUs. Each AU ends with a
CRC-16 as for FIBs. AAC core 960 samples per AU, core rate = DAC rate / (1 + sbr_flag).
AudioSpecificConfig given to faad2: object type 2 (AAC LC), or 5 (SBR) / 29 (PS) with the core rate index, then
the extension (output) rate index and object type 2; frame-length flag 1 (960), no core coder, no extension.
Sampling-frequency indices: 48 kHz 3, 32 kHz 5, 24 kHz 6, 16 kHz 8. Channel configuration 1 (mono, also with PS)
or 2.

### Band III blocks (centre MHz)
5A 174.928, 5B 176.640, 5C 178.352, 5D 180.064, 6A 181.936, 6B 183.648, 6C 185.360, 6D 187.072, 7A 188.928,
7B 190.640, 7C 192.352, 7D 194.064, 8A 195.936, 8B 197.648, 8C 199.360, 8D 201.072, 9A 202.928, 9B 204.640,
9C 206.352, 9D 208.064, 10A 209.936, 10N 210.096, 10B 211.648, 10C 213.360, 10D 215.072, 11A 216.928, 11N 217.088,
11B 218.640, 11C 220.352, 11D 222.064, 12A 223.936, 12N 224.096, 12B 225.648, 12C 227.360, 12D 229.072,
13A 230.784, 13B 232.496, 13C 234.208, 13D 235.776, 13E 237.488, 13F 239.200.

## Test vectors
- PRBS first 16 bits (above); frequency interleaving n → k (above).
- FIB CRC, Viterbi, RS and the whole chain are tested by round trip through the crate's own modulator
  (`synth`), written from this spec; no off-air recording yet.
- The MOT worked example below is checked byte for byte by `mot::tests::spec_example_bytes`.

## Open questions
- No off-air capture has been decoded yet: the first real-signal test should confirm the PRS table, the bit order of
  the QPSK mapping and the frequency interleaver direction (all self-consistent here). **Resolved:** a 26 s Band III
  capture (block 11D, u8 IQ at 2.048 MS/s, local only) decodes in the ignored test `tests::real_capture`
  (env `RUSTSDR_DAB_RAW`): ensemble, services, DAB+ audio, DL Plus and TII. SPI in X-PAD and a slide were not seen.
- TII (null-symbol carriers), FIG 0/8, 0/13, packet-mode data and DL Plus are not decoded. MOT slideshow in
  X-PAD is specified below ("MOT slideshow"), not yet implemented; its own open questions are listed there.
  **Resolved** for the slideshow: MOT in X-PAD is implemented in `mot.rs` and `pad.rs`, and a
  `dab_slide` event is checked end to end in `mp2_service_through_noise_and_frequency_offset` and
  `dab_plus_service_at_another_sample_rate`. TII and FIG 0/8, 0/13 are now decoded (`tii.rs`, `fic.rs`). Packet mode (SPI), MOT directory mode and DL Plus are now decoded too.

## MOT slideshow (X-PAD data groups, MOT, slideshow)

Source tags used in this section:
- **[401]** ETSI EN 300 401 V2.1.1 (2017-01), read: §5.3.3, §6.3.6, §7.4.2–§7.4.5.1.
- **[756]** ETSI TS 101 756 V2.4.1 (2020-08), read: table 16 (user application types), table 17 (MOT content
  types), table 19 (ContentName character sets), table 2b (DSCTy).
- **[234]** ETSI EN 301 234 V2.1.1 (MOT), read: §5.1 (MSC data group types and segmentation header),
  §6.1 (header core), §6.2 (header extension, PLI, parameter coding table 2), §6.2.4.1 (time parameter coding),
  §7.1 (header mode). The public PDF now downloads from etsi.org/deliver. No MOT decoder source was read.
- **[499]** ETSI TS 101 499 V3.1.1 (SlideShow), read: §6.2 / table 3 (the application's MOT parameter
  Ids), §9.3 (image size and display limits). No decoder source was read.

All multi-bit fields are MSB first; multi-byte fields are big-endian; b7 is the MSB of a byte. Byte order
reversal applies only to the X-PAD field as a whole (see PAD above); everything below is in logical order.

### Routing: which X-PAD sub-fields are slideshow [401][756]
- X-PAD application types: 1 = data group length indicator, 12 = MOT start of X-PAD data group, 13 = MOT
  continuation, 14/15 = MOT CA messages (ignore). Types 12–15 are reserved for MOT-based user applications.
- FIG 0/13 (§6.3.6) names the user application per service component: User Application Type (11 bits; 0x002 =
  SlideShow, [756] table 16), and for X-PAD: CA flag (1), CAOrg flag (1), Rfu (1), X-PAD AppTy (5, the *lowest*
  of the start/continuation pair), DG flag (1, **0 = MSC data groups used**), Rfu (1), DSCTy (6; 60 = MOT, [756] table 2b).
  A receiver that does not decode FIG 0/13 yet may treat AppTy 12/13 as slideshow (the usual case); a slideshow
  signalled on another AppTy pair (n, n+1) uses the same procedure with n/n+1 in place of 12/13. Do not decode
  when the FIG 0/13 CA flag is 1.

### Step 1: X-PAD sub-fields → MSC data groups (§7.4.5.1) [401]
An MSC data group in X-PAD is sent as **two** X-PAD data groups: first a 4-byte *data group length indicator*
(AppTy 1), then the MSC data group itself (AppTy 12, continued by 13).

Data group length indicator (4 bytes):

| bits | field |
|---|---|
| byte 0 b7–b6 | Rfa (2), zero |
| byte 0 b5 … byte 1 b0 | Data group length (14), unsigned: bytes of the following MSC data group, counting its header, session header, data field and CRC |
| bytes 2–3 | CRC-16 over bytes 0–1 (same CRC as FIBs: x¹⁶+x¹²+x⁵+1, preset all ones, complemented, MSB first) |

Transport:
- Short X-PAD (4 bytes per frame): frame n carries CI AppTy 1 + the first 3 indicator bytes; frame n+1 carries
  (no CI, i.e. a continuation of AppTy 1) the 4th indicator byte + 3 zero padding bytes; frame n+2 carries CI
  AppTy 12 + the first 3 bytes of the MSC data group. Later frames continue it, either without CI (continuation of
  the previous application) or, after another application interrupted it, with CI AppTy 13.
- Variable X-PAD: a sub-field with AppTy 1 (normally CI length code 0 = 4 bytes) is immediately followed by the
  sub-field with AppTy 12; nothing may sit between the two. The rest of the data group follows in AppTy 13
  sub-fields or CI-less continuation fields, possibly interleaved with other applications (e.g. DLS 2/3).
- When the data group ends inside a sub-field the rest is zero padding (§7.4.2.1/§7.4.2.2); the length indicator is
  the only way to know where the data group stops.

Assembler procedure (per audio service; state: `len_buf`, `pending_len`, `mot_buf`, `mot_len`):
1. For each sub-field `(app, bytes, has_ci)` in logical order (CI-less fields continue the previous application:
   AppTy 1 continues as 1, 12 continues as 13):
2. `app == 1`: if `has_ci`, `len_buf = bytes`, else append. Once `len_buf` has ≥ 4 bytes, check the CRC of its
   first 4 bytes; if good, `pending_len = Some(((b0 & 0x3F) << 8) | b1)`; drop `len_buf` (the rest is padding).
3. `app == 12`: take `pending_len` (clear it). If none, discard this group (its length is unknown) and ignore
   following 13s until the next 12. Else `mot_len = L`, `mot_buf = bytes`.
4. `app == 13`: if a group is open, append `bytes`.
5. Whenever `mot_buf.len() ≥ mot_len`: truncate to `mot_len`, hand it to step 2, close the group.
6. A new AppTy 1 or 12 with CI abandons any half-built group. Any other AppTy leaves the MOT group open.
   ~~(Implementation note: `pad.rs::feed` currently loses `has_ci`; it is needed in step 2 and step 6.)~~
   `pad.rs::feed` now keeps the CI flag per sub-field and passes it to `mot_feed`, which follows
   steps 1–6.

### Step 2: MSC data group parsing (§5.3.3) [401]
Layout (figure 12): data group header (2 or 4 bytes) | session header (optional) | data field (≤ 8 191 bytes) |
CRC (2 bytes, if CRC flag).

| field | bits | meaning |
|---|---|---|
| Extension flag | byte 0 b7 | 1 = 16-bit extension field follows byte 1 (CA use; skip it) |
| CRC flag | b6 | 1 = CRC at the end (transmitters always set it; receivers must honour 0, legacy) |
| Segment flag | b5 | 1 = segment field present |
| User access flag | b4 | 1 = user access field present |
| Data group type | b3–b0 | 0 general data, 1 CA messages; others defined by the DSCTy (MOT: below) |
| Continuity index | byte 1 b7–b4 | incremented when a group of the same type carries new content |
| Repetition index | byte 1 b3–b0 | remaining repetitions of the same content; 15 = indefinite |
| Extension field | 16 | only if Extension flag |

Session header, in this order when present:
- Segment field (2 bytes, if Segment flag): Last (b15; 1 = last segment), Segment number (b14–b0, 0 … 32 767,
  first segment is 0, +1 per segment).
- User access field (if User access flag): one byte Rfa (b7–b5), Transport Id flag (b4), Length indicator
  (b3–b0) = n, then n bytes: if the Transport Id flag is 1 the first 2 bytes are the Transport Id (16 bits,
  identifies one object: body plus header information); the remaining bytes are the end user address (ignore).
  Reject the group if the Transport Id flag is 1 and n < 2.

CRC (§5.3.3.4): **the same CRC-16 as FIBs and the PAD** (G(x) = x¹⁶+x¹²+x⁵+1, ITU-T X.25, register preset to all
ones, result complemented, sent MSB first) computed over header + session header + data field. `fec::crc_ok`
applies unchanged to the whole group when the CRC flag is 1. Drop groups that fail; when the CRC flag is 0 accept
the group unchecked.

MOT use of the header [234, §5.1]: Data group types: **3 = MOT header**, **4 = MOT body (unscrambled)**, 5 = MOT
body (scrambled, ignore), **6 = MOT directory (uncompressed)**, 7 = MOT directory (compressed). MOT data groups
always carry the segment field and a user access field with a Transport Id; groups of types 3–7 without both are
ignored. Every data field begins with a 2-byte *segmentation header*:

| bits | field |
|---|---|
| b15–b13 | Repetition count (3): how often this segment is repeated (informative, ignore) |
| b12–b0 | Segment size (13): bytes of segment data after this header |

The segment data is `data_field[2 .. 2 + segment_size]`; reject the group if `2 + segment_size` exceeds the data
field.

### Step 3: segment reassembly per Transport Id [234, §5.1; numbering from 401]
- Keep a small table of objects keyed by Transport Id (≥ 2 entries; header mode sends one object at a time but
  an encoder may interleave the next one; evict the oldest).
- Two independent segment sets per object: header (type 3) and body (type 4). Store segment `k` by segment
  number; a repeated segment already stored is ignored. Remember the segment number that arrived with Last = 1.
- A set is complete when Last has been seen at segment N and all segments 0 … N are present; the content is the
  concatenation in segment-number order.
- The header is complete when its byte count equals HeaderSize (step 4); the body when its byte count equals
  BodySize from the header. A mismatch discards that set.
- An object is ready when header and body with the same Transport Id are both complete. After it is shown, keep
  its Transport Id as "done" so repetitions are not shown again; a header with a new Transport Id starts a new
  object.

### Step 4: MOT header core and extension [234, §6.1–§6.2; content type/subtype values per 756 table 17]
Header core, 7 bytes (56 bits, MSB first):

| bits (of 56) | field | width |
|---|---|---|
| 55–28 | BodySize: bytes of the (uncompressed) body | 28 |
| 27–15 | HeaderSize: bytes of the whole header, core (7) + extension | 13 |
| 14–9 | ContentType ([756] table 17: 2 = image) | 6 |
| 8–0 | ContentSubType ([756] table 17, image: 1 = JFIF/JPEG, 3 = PNG) | 9 |

Header extension: the bytes `header[7 .. HeaderSize]`, a sequence of parameters:
- Byte 0: PLI (b7–b6), ParamId (b5–b0).
- PLI 0: no data. PLI 1: 1 data byte. PLI 2: 4 data bytes. PLI 3: a *data field length indicator* follows:
  first byte b7 = Ext flag; Ext 0: length = b6–b0 (7 bits, 0 … 127); Ext 1: length = 15 bits (b6–b0 of this
  byte, then the next byte), 0 … 32 767. Then `length` data bytes.
- Parse until HeaderSize; a parameter running past HeaderSize makes the header invalid. Unknown ParamIds are
  skipped by their length.

Parameters a slideshow uses:

| ParamId | name | PLI / data | use |
|---|---|---|---|
| 0x0C | ContentName | 3; byte 0: charset (b7–b4) + Rfa (b3–b0), then the name bytes | name of the slide (file name); charset per [756] table 19: 0 = EBU Latin (annex C), 4 = ISO 8859-1, 15 = UTF-8 |
| 0x05 | TriggerTime | 2 (4 bytes) or 3 (6 bytes) | when to show; see below |
| 0x04 | ExpireTime | 2/3 (absolute UTC, coded like TriggerTime) | optional; a basic receiver may ignore it |
| 0x25 | CategoryID/SlideID | 3 or 1/2; CategoryID (8) + SlideID (8) | optional, categorised slideshow |
| 0x26 | CategoryTitle | 3 | optional |
| 0x27 | ClickThroughURL | 3 | optional |
| 0x28 | AlternativeLocationURL | 3 | optional |

(ParamId 0x0C ContentName is from EN 301 234 [234, table 2]. ParamIds 0x04 ExpireTime, 0x05 TriggerTime and
0x25–0x28 are **SlideShow** application parameters defined in TS 101 499 [499, table 3] — EN 301 234 only lists
0x05 as "user-application specific, see [5]". Correction from the previous [unverified] note: 0x04/0x05 are
TS 101 499 parameters, not EN 301 234, and 0x04 is the SlideShow **ExpireTime**, not EN 301 234's own
**Expiration** parameter, which is ParamId **0x09** [234, table 2] and is not used by the slideshow. The code
reads only 0x05, 0x11 CompressionType and 0x23 CAInfo, whose Ids are confirmed correct, so no code value changed.)
~~The `fic::text` decoder handles charsets 0 and 15; ContentName also needs 4 (ISO 8859-1: byte = code point).~~
`fic::text` handles charsets 0, 4 (ISO 8859-1: byte = code point), 6 and 15; ContentName uses it.

Time fields (TriggerTime, ExpireTime) [234, §6.2.4.1, figure 28]: Validity flag (1), MJD (17), Rfu (2), UTC flag
(1), UTC time: UTC flag 0 → hours (5) + minutes (6) (whole field 4 bytes); UTC flag 1 → hours (5), minutes (6),
seconds (6), milliseconds (10) (6 bytes). **Validity flag 0 means "now"**; MJD and UTC are then 0 (4 zero bytes).
(TS 101 499 codes TriggerTime and ExpireTime "in the form given in EN 301 234 clause 6.2.4.1", with milliseconds 0.)

### Step 5: slideshow presentation (header mode) [234, §7.1; sizes 499, §9.3]
- SlideShow uses MOT **header mode**: each object is one header (type 3) + one body (type 4) linked by the
  Transport Id. **Directory mode** (type 6/7) instead sends one directory listing the headers of all objects in a
  carousel, with bodies in type 4; it is used by other MOT applications (e.g. SPI). A basic slideshow receiver
  ignores types 5, 6, 7.
- Accept ContentType 2 with ContentSubType 1 (JPEG) or 3 (PNG) [756 values]; ignore other types. ContentType 5
  (MOT transport) subtype 0 = header update, 1 = header only [756]: a header update carries new parameters (e.g.
  a TriggerTime) for an object already received with the same Transport Id; optional.
- Size limits [499, §9.3]: a receiver shall decode images up to 50 kB (51 200 bytes); display resolution
  320 × 240 pixels (¼-VGA), rescaled by the receiver if different (the enhanced profile raises the image limit to
  450 kB). The 128-byte ContentName limit stated earlier was not found in TS 101 499 V3.1.1 and is dropped.
  Drop bodies over the limit (also protects memory).
  The implementation drops bodies over 256 kB instead (`MAX_BODY` in `mot.rs`) because some
  stations send more than 50 kB; it does not scale or check the picture size.
- Show a slide when header and body are complete and TriggerTime is absent, "now" (validity flag 0) or not in
  the future; a future TriggerTime holds the slide until that UTC time (needs FIG 0/10 time; without it, show at
  once). A newer slide replaces the shown one. Display the ContentName as caption/file name.
  The implementation holds a slide whose TriggerTime is in the future (`Mot::due`); the ensemble time
  counts on from the last change of FIG 0/10, so a station sending whole minutes is followed to the
  second. Repeats of a finished Transport Id are not shown again (the last 16 are remembered); up to 4
  objects are collected at once.
- The implementation also accepts a body whose content type is not 2/1 or 2/3 when its bytes start
  with a JPEG (FF D8) or PNG signature. The plugin sends the bytes in the `dab_slide` event; the app decodes them.
- Image decoding: JPEG/PNG via an existing image crate; a decode failure drops the slide silently.

### Worked example (derived for tests)
One body segment: MOT body (type 4), segment 0, Last = 1, Transport Id 0x1234, continuity 0, repetition 0, body
"ABCDE".

| bytes | meaning |
|---|---|
| `74` | ext 0, CRC 1, segment 1, user access 1, type 0100 = 4 |
| `00` | continuity 0, repetition 0 |
| `80 00` | Last 1, segment number 0 |
| `12` | Rfa 000, Transport Id flag 1, length indicator 2 |
| `12 34` | Transport Id |
| `00 05` | segmentation header: repetition count 0, segment size 5 |
| `41 42 43 44 45` | "ABCDE" |
| `01 7A` | CRC-16 over the 14 bytes above |

Whole group: `74 00 80 00 12 12 34 00 05 41 42 43 44 45 01 7A` (16 bytes). Its length indicator (AppTy 1):
`00 10 F0 C1`.

Matching header (type 3) for the same Transport Id: BodySize 5, ContentType 2/1 (JPEG), ContentName "a.jpg" in
ISO 8859-1, TriggerTime now. Header (20 bytes): core `00 00 00 50 0A 04 01` (BodySize 5, HeaderSize 20, 2, 1),
ContentName `CC 06 40 61 2E 6A 70 67` (PLI 3/ParamId 0x0C, length 6, charset 4), TriggerTime `85 00 00 00 00`
(PLI 2/ParamId 5, now). Data group: `73 00 80 00 12 12 34 00 14` + header + CRC `DD DB` (31 bytes); length
indicator `00 1F 01 2E`.

Short X-PAD frames (logical order, before reversal) for the body group: `01 00 10 F0` (CI AppTy 1 + 3 bytes),
`C1 00 00 00` (no CI), `0C 74 00 80` (CI AppTy 12), then CI-less `00 12 12 34`, `00 05 41 42`, `43 44 45 01`,
`7A 00 00 00`.

The data group and length-indicator bytes use only [401] rules except the type value 4 [234, §5.1.2] and the
segmentation header [234, §5.1.1, figure 7: RepetitionCount (3) + SegmentSize (13)]; the CRC values were computed
with the CRC of `fec::crc16`.

### Open questions
- Checked against the standards (no longer open): data group type numbers 3/4/5/6/7 [234, §5.1]; segmentation
  header widths (3 + 13) [234, §5.1.1]; header core widths (28/13/6/9; 6/9 match [756] table 17's b14–b9/b8–b0)
  [234, §6.1]; PLI coding and the Ext-flag length indicator [234, §6.2]; ParamIds 0x0C [234, table 2] and
  0x04/0x05/0x25–0x28 [499, table 3]; the time field layout and that validity flag 0 (4 zero bytes) means "now"
  [234, §6.2.4.1]; that SlideShow uses MOT header mode [234, §7.1]; the 50 kB and 320 × 240 limits [499, §9.3].
  Still open: `mot.rs` follows these layouts, but its tests only check them against this spec's own worked
  example, not against a real EN 301 234 / TS 101 499 conformance vector.
- Not found in the read standards: a 128-byte ContentName limit (TS 101 499 V3.1.1 states no such limit — dropped
  above); whether TS 101 499 defines special ContentName values or a "delete/clear" behaviour.
- MOT over packet mode (slideshow in its own sub-channel): the same data groups as in X-PAD, joined
  from packets (`msc::Packets`); found through FIG 0/13 (user application 2) on a packet component of
  the playing service.
- Compressed bodies (CompressionType parameter, gzip per [756] table 18) are not expected for slideshow; ignore.
- FIG 0/13 is decoded now (`fic.rs`), but X-PAD still assumes the AppTy pair 12/13. Still open: `pad.rs` routes
  AppTy 1, 12 and 13 to MOT unconditionally.

## Journaline (TS 102 979)

Source tag: **[979]** ETSI TS 102 979 V1.1.1, read: §5 (JML object and content format), §8.1 (DAB
transport). Public PDF from etsi.org/deliver; no decoder source was read. Implemented in `journaline.rs`.

Journaline is a text news service: a tree of self-contained **JML objects** ("Journaline Markup Language", an
XML-based binary coding). Object ID **0x0000** is the root / point of entry, typically a menu; menu items link to
other object IDs, which hold more menus or messages. Up to 20 hierarchy levels, 32 link items per menu.

**DAB transport [979, §8.1.1].** Every JML object is carried as **one MSC data group** — over the same X-PAD data
channel (AppTy 1/12/13) or packet mode as the slideshow, so the groups arrive via `pad.rs`'s `mot_groups`. The
group header is fixed to 2 bytes with Ext = 0, **CRC = 1**, Segment = 0, UserAccess = 0 (no session header, no
segmentation); the CRC is the usual `fec::crc16`. Data group type **0000 = one JML object**, **0110 = one
management-data block** (TOC etc.; skipped — objects are self-describing). The data group field (≤ 4092 bytes) is
the JML object. Because Journaline groups have no segment/user-access field, the slideshow's MOT reassembly (which
needs types 3/4 with those fields) ignores them, and the Journaline decoder ignores slideshow groups (type 3/4),
so both can read the same `mot_groups` stream.

**JML object [979, §5].** Standard header (3 bytes): Object ID (16), then an object descriptor byte = Object Type
(3) + Static flag (1) + Compress flag (1) + Revision index (3). Object Type: 1 = menu, 2 = plain-text message,
3 = title-only message (ticker), 4 = list message; 0 and 5–7 reserved (ignored). An optional extended header of a
size fixed per service follows, signalled in FIG 0/13 user-application data — **assumed length 0** here (shortcut).
If the Compress flag is set, a compression-method byte (0x08 = deflate) precedes a deflated content section — such
objects are **dropped** (shortcut: no deflate decoder in the crate). The content section is UTF-8 text structured
by 1-byte **JML codes** 0x00–0x0F: 0x00 end, 0x01 title (mandatory, ≥ 1 char), 0x02 link item (2-byte target
object ID + label text, menus only), 0x03 body text (plain-text message), 0x04 list item (one line), 0x05 list
column separator. **Escape sequences** 0x10–0x1F carry formatting (line/word breaks, highlight, data sections
with a 1-byte length, 2-byte extended codes); the decoder skips them, emitting plain text. Control codes never
split a UTF-8 character (every continuation byte is ≥ 0x80).

`journaline.rs` decodes each object into `{id, kind, static, title, items:[{target,label}], text}` and caches it
by object ID, emitting `dab_journaline` once per change (an unchanged carousel repeat is suppressed by comparing
to the cache). The root menu (object 0) and the message objects its items link to are all decoded; `group_bytes`
is the matching encoder for the round-trip test.

- **Packet mode.** A packet-mode component with user application type 0x44A (FIG 0/13) is read too: the playing
  service's own (secondary) component, else the ensemble's Journaline data service. Its packets are joined into
  data groups (EN 300 401 §5.3.2, `msc::Packets`) and go into the same `mot_groups` stream, so the same decoder
  and the same `dab_journaline` events (with the playing service's SId) serve both. The test transmitter sends a
  Journaline data service in the SPI sub-channel at packet address 0x102.
- shortcut: management data (TOC, timeouts, favourites, text-to-speech and location data sections) is not used;
  JML objects render fully without it.
