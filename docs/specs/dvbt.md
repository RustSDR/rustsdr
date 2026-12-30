# Spec: DVB-T channel finder and receiver

- **Spec author:** a spec author (read the public ETSI/ITU documents below). Implemented in the same session by the same author; the clean-room line here is "public specifications only, no other DVB implementation read".
- **Sources:** ETSI EN 300 744 V1.6.2 (DVB-T framing, channel coding, modulation); ETSI EN 302 755 V1.4.1 §7.2.1 and annex on P1 (DVB-T2, only to recognise its P1 symbol); ETSI EN 300 468 (SDT, service descriptor, annex A text); ITU-T H.222.0 / ISO/IEC 13818-1 (TS packets, PAT, PMT, CRC-32); ETSI TS 101 154 (which stream types carry what); Wikipedia "DVB-T", "Band III", "UHF television broadcasting" (channel rasters). All in KNOWLEDGE.md § Provenance.

## Implementation status
- **Implemented in:** `plugins/channels/dvbt` (`finder.rs`, `p1.rs`, `tps.rs`, `ofdm.rs`, `inner.rs`, `fec.rs`, `rx.rs`, `ts.rs`, `synth.rs`); the RS(204,188) coder is the shared one in `crates/sdr-dsp/src/rs.rs` (also used by DAB+ RS(120,110)).
- **Done:** channel raster, OFDM 2K/8K with all guards, pilots and TPS (BCH corrected), the full channel-coding chain, DVB-T2 P1 detection, TS/PAT/PMT/SDT, the finder (from about 1 MS/s), the receiver (input at least the elementary rate, up to 20 MS/s), `.ts` recording of one service, and the channel's distinct paths (`dvbt_sfn`: the inverse FFT of the scattered-pilot estimate on every third carrier, Hann-windowed, peaks within 20 dB of the strongest, delays after the earliest) for the Position tab's TDOA.
- **Partial:** EN 300 468 text (see open questions). **Not implemented:** hierarchical decoding, DVB-T2 beyond P1, picture and sound.
- **Viterbi:** DVB-T keeps its own streaming K = 7 punctured soft Viterbi in `fec.rs`; it does not use the r = 1/2 block decoder in `crates/sdr-dsp/src/viterbi.rs`.
- **Tests:** `tests.rs`: `receiver_round_trip_2k_16qam_bit_exact`, `receiver_round_trip_8k_64qam_with_clock_error`, `receiver_lists_services`, `records_the_selected_service`, `finder_reads_tps_through_an_rtl_sdr_view`, `finder_tells_dvb_t2_by_its_p1`, `finder_2k_at_2_048_ms_and_noise_only`, `two_transmitters_show_as_two_paths`, `conformance`; unit tests `fec::dispersal_prbs_and_round_trip`, `fec::reed_solomon_corrects_eight`, `fec::forney_pair_delays_every_byte_equally`, `fec::viterbi_decodes_every_rate_through_noise`, `tps::round_trip_with_two_errors`, `inner::symbol_permutation_is_a_permutation`, `p1::carriers_match_the_worked_example`, `ts::crc_check_value`.
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:**
  - `rx.rs`: hierarchical (two-stream) multiplexes are not decoded.
  - `rx.rs`: a slow DC tracker removes a zero-IF spike instead of a notch.
  - `rx.rs`: the impulse response repeats every Tu/3, so paths more than Tu/6 from the strongest (149 µs in 8K, 37 µs in 2K) fold over.
  - `ts.rs`: ISO 6937 accents and non-Latin ISO 8859 parts come out as Latin-1.
  - `fec.rs`: scalar single-thread Viterbi, about real time for 64-QAM 2/3 on a fast core.

## Behaviour

### Channel raster (Europe)
| Band | Channels | Centre | Bandwidth |
|---|---|---|---|
| VHF III | 5–12 | 142.5 + 7·N MHz | 7 MHz |
| UHF | 21–69 | 306 + 8·N MHz | 8 MHz |

### OFDM (EN 300 744 §4.4–4.5)
- Elementary period T = 7/64 µs in 8 MHz channels (scale by 8/bw otherwise): sample rate bw·8/7.
- 2K: FFT 2048, carriers 0..1704 (Kmax = 1704), 1512 data cells per symbol. 8K: 8192, 6816, 6048.
- Guard Δ/Tu = 1/32, 1/16, 1/8, 1/4 (TPS codes 0–3); 68 symbols per frame, 4 frames per super-frame.
- Carrier k sits at FFT bin k − Kmax/2 (centre carrier at DC).
- Scattered pilots: k = Kmin + 3·(l mod 4) + 12p. Continual pilots: table 7 (45 in 2K, 177 in 8K). TPS carriers: table 8 (17 / 68).
- Pilot sign from PRBS X¹¹ + X² + 1, all-ones start, one bit per carrier index k (w_k); pilot value 4/3·2(½ − w_k), real.
- TPS: DBPSK across symbols, each frame starting from 2(½ − w_k); a 0 keeps the phase, a 1 inverts it; all TPS carriers of a symbol carry the same bit.

### TPS block (68 bits, one per symbol)
| Bits | Content |
|---|---|
| s0 | differential reference |
| s1–s16 | sync 0011010111101110 (frames 1, 3), inverted (frames 2, 4) |
| s17–s22 | length: 010111 (no cell id) or 011111 (cell id) |
| s23–s24 | frame number in super-frame |
| s25–s26 | constellation (QPSK, 16, 64-QAM) |
| s27–s29 | hierarchy (0 = none) |
| s30–s32, s33–s35 | HP and LP code rate (1/2, 2/3, 3/4, 5/6, 7/8) |
| s36–s37 | guard |
| s38–s39 | mode (2K, 8K) |
| s40–s47 | cell id: high byte in frames 1, 3; low byte in frames 2, 4 |
| s48–s53 | zeros |
| s54–s67 | BCH(67,53) parity of s1–s53, shortened from (127,113), h(x) = x¹⁴+x⁹+x⁸+x⁶+x⁵+x⁴+x²+x+1 |

### Channel coding (EN 300 744 §4.3)
| Stage | Constants |
|---|---|
| Energy dispersal | PRBS 1 + X¹⁴ + X¹⁵, init 100101010000000, restarted every 8 packets; first sync inverted to 0xB8; syncs not scrambled but the generator runs on |
| Outer code | RS(204,188) shortened from (255,239), field p(x) = x⁸+x⁴+x³+x²+1, generator roots α⁰…α¹⁵ |
| Outer interleaver | Forney, I = 12 branches, M = 17 bytes; sync bytes on branch 0 |
| Inner code | K = 7, G1 = 171₈ (X), G2 = 133₈ (Y), punctured per table 2 |
| Bit interleaver | v = 2/4/6 streams, 126-bit blocks, H_e(w) = (w + offset_e) mod 126 with offsets 0, 63, 105, 42, 21, 84 |
| Symbol interleaver | 12-bit (2K) / 13-bit (8K) LFSR, table 3 bit permutation; even symbols y[H(q)] = y'[q], odd y[q] = y'[H(q)] |
| Mapping | Gray, fig. 9; y0/y1 give the signs of I/Q; normalisation 1/√2, 1/√10, 1/√42 |

### DVB-T2 P1 (EN 302 755 §7.2.1)
1K symbol (T = 7/64 µs at 8 MHz), 384 active carriers out of 853 (table), C-A-B: C = first 542 samples of A shifted up by f_SH = 1/(1024T), B = last 482 samples shifted likewise. Detection here: correlate C against A and B against A with that shift removed.

### Transport stream (H.222.0, EN 300 468)
188-byte packets, sync 0x47, PID 13 bits, PSI sections with pointer field, CRC-32/MPEG-2. PAT (PID 0, table 0x00), PMT (table 0x02), SDT actual (PID 0x11, table 0x42) with service descriptor 0x48. Service type 0x01/0x16/0x19/0x1F TV, 0x02/0x0A radio.

### Finder (partial band, what the plugin does)
Resample to a working rate that puts one OFDM carrier per FFT bin of a reduced FFT; cyclic-prefix correlation over all mode/guard layouts (DVB-T and T2) gives mode and guard and the fractional frequency offset; P1 decides DVB-T2; for DVB-T, continual pilots give the integer carrier offset, the visible TPS carriers give the TPS block (BCH corrected) and the pilots give MER.

## Test vectors
- PRBS for energy dispersal starts 0x03 0xF6 (checked in `fec::tests`).
- Pilot PRBS first bits 11111111111 0000… (`ofdm::tests`).
- 2K symbol interleaver H(0..2) = 0, 1024, 16 (the first values from the table 3a LFSR, `inner::tests`).
- P1 worked example: carriers 44, 45, 47, 51 of the S1/S2 pattern (`p1::tests`).
- Synthetic multiplexes from `synth.rs` decoded bit-exactly (`tests.rs`).

## Open questions
- Not checked on a real off-air recording: TPS sign conventions, scattered pilot phase reference, Forney branch alignment against a real modulator.
- Hierarchical modulation (α = 1, 2, 4) recognised in TPS but not decoded. Still open: a `shortcut:` in `rx.rs` keeps it that way.
- Picture and sound are not decoded: no licence-compatible pure Rust MPEG-2 / H.264 (interlaced) decoder; selected services are recorded as .ts. Still open; recording is covered by `records_the_selected_service`.
- EN 300 468 text uses ISO 6937 by default; only its ASCII part and the ISO 8859 selector byte are handled. Still open: per the `shortcut:` in `ts.rs`, ISO 6937 accents and non-Latin ISO 8859 parts come out as Latin-1.
