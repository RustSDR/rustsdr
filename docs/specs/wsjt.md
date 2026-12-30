# Spec: WSJT-X slow, weak-signal and meteor-scatter modes (FST4, FST4W, JT65, JT9, MSK144)

- **Spec author:** read from the WSJT-X source (GPL-3.0) by the implementer.
- **Sources:** WSJT-X `lib/fst4/genfst4.f90`, `gen_fst4wave.f90`, `get_crc24.f90`, `encode240_101.f90`,
  `encode240_74.f90`, `ldpc_240_101_generator.f90`, `ldpc_240_101_parity.f90`, `ldpc_240_74_generator.f90`,
  `ldpc_240_74_parity.f90`, `fst4sim.f90`, `lib/fst4_decode.f90`, `lib/77bit/packjt77.f90` (type 0.6),
  `models/FrequencyList.cpp` (default dials); JT65: `lib/gen65.f90`, `setup65.f90`, `wrapkarn.c`,
  `init_rs.c`, `interleave63.f90`, `graycode65.f90`, `igray.c`, `packjt.f90`, `jt65sim.f90`; JT9:
  `lib/gen9.f90`, `entail.f90`, `encode232.f90`, `conv232.f90`, `interleave9.f90`, `jt9sync.f90`,
  `jt9sim.f90`; MSK144: `lib/genmsk_128_90.f90`, `encode_128_90.f90`, `ldpc_128_90_generator.f90`,
  `ldpc_128_90_reordered_parity.f90`, `crc13.cpp`, `msk144sim.f90`. See
  KNOWLEDGE.md § Provenance.

## Implementation status
- **Implemented in:** `crates/ft8` (`modem.rs` modes, framing and codewords; `fst4.rs` codes and
  CRC-24; `decode.rs` the shared FT8 decoder; `message.rs` type 0.6); `crates/jt` (JT65 and JT9:
  `message.rs` 72-bit messages, `jt65.rs` and `jt9.rs` framing, `decode.rs`); `crates/sdr-dsp/src/rs.rs`
  (GF(64) RS); `crates/wspr/src/message.rs` (shared call and grid packing), `crates/wspr/src/fec.rs`
  (the shared K=32 code and Fano decoder); `crates/ft8/src/msk144.rs` (MSK144); `plugins/channels/ft8` (mode setting).
- **Done:** FST4 at 15, 30, 60, 120, 300, 900 and 1800 s; FST4W at 120, 300, 900 and 1800 s; WSPR
  Types 1–3 inside type 0.6 (Type 1 packed, all three unpacked). A 1800 s period takes several hundred
  MB while it decodes (the whole-period spectrum).
- **JT65 done:** A, B and C; standard, CQ/QRZ/DE (with CQ nnn, CQ DX, CQ + two letters), report
  and free-text messages, and the type 2 CQ/QRZ/DE forms with a prefix or suffix (unpacked only).
- **JT65 not implemented:** the soft-decision (Koetter–Vardy / FT) decoder, so about 2 dB short of
  WSJT-X; calls with a prefix or suffix inside a standard message (packed as free text, and the type 1
  add-on table not unpacked); shorthand two-tone messages; the inverted sync of "OOO"; subtraction.
- **JT9 done:** one-minute JT9 (the same messages as JT65), soft bits into WSPR's Fano decoder, down to
  about −25 dB. **Not implemented:** the slow JT9 variants (2 to 30 min) and the wide fast JT9 E–H
  submodes; subtraction.
- **MSK144 done:** 15 s periods, 77-bit messages; one 72 ms frame decodes when strong (a 0.2 s ping at +2 dB in the
  tests), and a 1 s ping decodes down to
  about −6 dB (2500 Hz) by averaging up to three frames. The event's `dt_s` is the time of the ping into
  the period (as WSJT-X's T column). **Not implemented:** the short MSK40 messages (`<call call> report`),
  30 s periods, a search wider than 1500 ± 100 Hz, OSD and a-priori decoding, transmitting.
- **Not implemented:** WSJT-X's coherent bit metrics over 2, 4 and 8 symbols (ours use one symbol, so weak
  signals decode a few dB later than in WSJT-X); FST4W decoding without the CRC (Keff 50 against a list of
  calls heard before); the noise blanker; transmitting.
- **Tests:** `ft8::decode::tests::decodes_fst4_and_fst4w` (FST4-15/60/120 and FST4W-120 in noise),
  `ft8::fst4::tests::*`, `ft8::modem::tests::symbols_hold_sync_and_codeword`,
  `ft8::message::tests::wspr_messages_of_type_0_6`, `sdr_ch_ft8` `decodes_ft8_and_ft4_from_iq` (FST4-15 from IQ),
  demo `fst4_and_fst4w_on_136_khz` (ignored, slow); JT65: `jt::decode::tests::*`,
  `jt::jt65::tests::frame_and_code`, `jt::message::tests::*`, `sdr_dsp::rs::tests::jt65_code_corrects_25_symbol_errors`,
  `sdr_ch_ft8` `decodes_ft8_and_ft4_from_iq` (JT65A and JT9 from IQ), demo `jt65_and_jt9_on_20m` (ignored);
  JT9: `jt::jt9::tests::frame_and_code`, `jt::decode::tests::decodes_each_submode_with_offsets` (JT9 at −25 dB);
  MSK144: `ft8::msk144::tests::*`, `sdr_ch_ft8` `decodes_msk144_pings_from_iq`, demo `msk144_ping_on_6m` (ignored).
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:** `crates/jt/src/message.rs` (compound calls), `crates/jt/src/decode.rs`
  (hard decisions, no subtraction, no shorthand messages), `crates/ft8/src/msk144.rs` (fixed centre, no
  MSK40, OSD or a priori).

## Behaviour

### FST4 and FST4W
4-GFSK (BT 2, as FT8), tone spacing = symbol rate = 12000 / nsps Hz, 160 symbols:
`S8 D30 S8 D30 S8 D30 S8 D30 S8`. Sync words alternate `0 1 3 2 1 0 2 3` (blocks 1, 3, 5) and
`2 3 1 0 3 2 0 1` (blocks 2, 4). Data: 120 symbols of 2 bits, Gray map 00→0, 01→1, 11→2, 10→3, the
first codeword bit the high bit. Ramps: a quarter symbol of raised cosine at each end.

| Period (s) | nsps at 12 kHz | Baud = spacing (Hz) | Transmission (s) | Starts after the boundary (s) |
|---|---|---|---|---|
| 15 | 720 | 16.667 | 9.6 | 0.5 |
| 30 | 1680 | 7.143 | 22.4 | 1.0 |
| 60 | 3888 | 3.086 | 51.8 | 1.0 |
| 120 | 8200 | 1.463 | 109.3 | 1.0 |
| 300 | 21504 | 0.558 | 286.7 | 1.0 |
| 900 | 66560 | 0.180 | 887.5 | 1.0 |
| 1800 | 134400 | 0.089 | 1792.0 | 1.0 |

FST4W uses 120 s and longer. The reported frequency is tone 0's, DT relative to the nominal start.

**FST4:** the 77-bit message (FT8 packing) XORed with FT4's 77-bit sequence (`rvec`), then CRC-24, then
LDPC(240,101). **FST4W:** a 50-bit message, the first 50 bits of a type 0.6 payload (i3 = 0, n3 = 6), not
scrambled, then CRC-24, then LDPC(240,74). CRC-24: polynomial 0x100065B, initial 0, over the bits followed
by 24 zeros. Both codes are systematic (message, CRC, parity) and every codeword bit is in three checks.

**Type 0.6** (bits 48–50 pick the WSPR type): Type 1 (`x00`): c28, g15 grid (as FT8's), power in 5 bits
= round(0.3 × dBm), dBm 0–60. Type 2 (`xx1`): c28, 16-bit prefix (base 36, below 46656) or suffix
(46656 + value), power. Type 3 (`010`): 22-bit hash of the call, 25-bit 6-character grid in base
18·18·10·10·25·25 (24, 24 in the last two places: a 4-character grid).

Default dials (USB): FST4 136.000 kHz, 474.200 kHz, 1.839 MHz; FST4W 136.000 kHz, 474.200 kHz,
1.8368 MHz and the HF WSPR dials.

### JT65
126 symbols of 4096/11025 s (0.3715 s; 4458.3 samples at 12 kHz), from 1 s after the minute, in 60 s
periods. Tone 0 (the sync tone) where the pseudo-random sync vector is 1 (63 symbols); data symbol + 2
(tones 2–65) where it is 0. Tone spacing 11025/4096 Hz × 1 (A), 2 (B) or 4 (C). Frequency reported:
the sync tone's.

Data: twelve 6-bit symbols of the 72-bit message → RS(63,12) over GF(64), p(x) = x^6 + x + 1, roots
α^3 … α^53 (Karn's codec with the data reversed in, and the whole codeword sent reversed: 51 parity
symbols, then the 12 data symbols in order) → interleaver (symbol k to position 9·(k mod 7) + k div 7)
→ Gray code (n XOR n>>1).

72-bit message: 28-bit call 1 (or CQ = NBASE+1, QRZ = NBASE+2, CQ nnn = NBASE+3+nnn, DE = 267796945,
NBASE = 37·36·10·27³), 28-bit call 2 (WSPR's call packing), 16-bit grid field (WSPR's grid packing
below 32400; 32401 blank, 32401+n for −n dB (n 1–30), 32431+n for R−n, 32462 RO, 32463 RRR, 32464 73;
reports −50 … +49 outside that sent as grid KA*nn*/LA*nn* with nn = report + 50), or free text when the
grid field is 32768 and up (13 characters from `0-9A-Z +-./?`, base 42, 5 + 5 + 3 with one bit of the
third part moved into each of the others). "CQ DX" travels as the call CQ9DX, "CQ XY" as E9XY.

### JT9
85 symbols of 6912 samples at 12 kHz (0.576 s, 1.736 baud), from 1 s after the minute, in 60 s periods.
Tone 0 (the sync tone) on the 16 symbols where the sync vector is 1 (symbols 1, 2, 5, 10, 16, 23, 33,
35, 51, 52, 55, 60, 66, 73, 83, 85, counting from 1); Gray-coded data symbol + 1 (tones 1–8) on the
other 69. Tone spacing = the symbol rate. Frequency reported: the sync tone's.

Data: the same 72-bit message as JT65 (the twelve 6-bit symbols' bits, first symbol's top bit first)
and 31 zero bits → K=32 r=1/2 convolutional code with WSPR's polynomials 0xF2D05351 and 0xE4613C47
(206 bits) → bit-reversal interleaver (encoder bit i to the i-th 8-bit reversal below 206) → one zero
bit appended (207) → 3 bits per symbol, first bit most significant → Gray code (n XOR n>>1).

### MSK144
77 message bits + CRC-13 (polynomial 0x15D7, computed over the 77 bits zero-padded to 96, sent most
significant bit first) → LDPC(128,90) (codeword: the 90 bits, then 38 parity bits; every bit in three
checks) → frame of 144 bits: sync `01110010`, codeword bits 1–48, the sync again, bits 49–128. Sent as
MSK at 2000 bit/s, 6 samples per bit at 12 kHz, tones at the centre (1500 Hz by default) ∓ 500 Hz, the
72 ms frame repeated for the whole 15 s period. Tone sequence from the bits b (±1, b₁ first) as in
`genmsk_128_90.f90`: for i = 1…72, tone(2i−1) = 1 − (b₂ᵢ·b₂ᵢ₋₁ + 1)/2 and
tone(2i) = 1 + (b₂ᵢ·b₂ᵢ₊₁ − 1)/2 (b₁₄₅ = b₁), tone 1 the upper. Seen as offset QPSK with half-sine
pulses over two bits: bit n's pulse starts 6·(n − 2) samples into the frame (bit 1 straddles the frame
boundary), even n on the imaginary axis, odd n on the negative real axis, times the bit.

## Test vectors
The tests encode with our own port of the WSJT-X encoder and decode in noise (FST4W-1800 was also
checked once at −38 dB). WSJT-X publishes sample recordings (GPL-3.0) on its download site under
`samples/FST4+FST4W/`; the ignored `ft8` test `wav` decodes them from a local folder with
`FT8_WAV_DIR` and `FT8_WAV_MODE` (not committed). `210115_0058.wav` as FST4-60 gives
`CQ K9KFR EN71` (+1 dB, 1331 Hz) and `CQ N5TM EL29` (−8 dB, 1101 Hz). The two 1800 s files
(`201230_0300.wav`, `210203_0600.wav`) give nothing in any 900/1800 s mode: their signals are most likely below
what single-symbol metrics reach.

JT65: `130610_2343.wav` from WSJT-X's `samples/JT9+JT65/` (GPL-3.0, not committed) decodes as JT65A
to `VA3UG F1HMR 73`, `KK4DSD W7VP -16`, `BG THX JOE 73`, `N2SU W0JMW R-14`, `YV6BFE F6GUU R-08`,
`RA3Y VE3NLS 73` and `CQ DL7ACA JO40` (ignored test `jt::decode::tests::wav`, `JT_WAV_DIR`).
The simulated JT65B sample `000000_0001.wav` (−22 dB and weaker) decodes to nothing.

JT9: `130418_1742.wav` from `samples/JT9/` decodes to `JA1KAU PD0JAC -23`, `G7CNF N4HFA EL89`,
`CQ M0WAY IO82`, `K1JT KF4RWA 73` and `CQ GM7GAX IO75` (−24 dB); `130610_2343.wav` (JT9+JT65) as JT9 to
`EI3HGB DD2EE JO31`, `WB8QPG IZ0MIT -11` and `CQ M0ABA JO01` (at 3.2–3.8 kHz, above the channel's
2.8 kHz search limit, so seen only by the test with its 4 kHz limit). `JT_MODE=JT9`.

MSK144: `181211_120500.wav` and `181211_120800.wav` from WSJT-X's `samples/MSK144/` decode to
`K1JT WA4CQG EM72` (+4 dB, 8.72 s, 1487 Hz) and `CQ KD9VV EN71` (+5 dB, 12.13 s, 1496 Hz), one frame each
(ignored test `ft8::msk144::tests::msk144_wav`, `MSK144_WAV_DIR`).

## Open questions
- Coherent block metrics would bring FST4's threshold close to WSJT-X's.
