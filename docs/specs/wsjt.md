# Spec: WSJT-X slow and weak-signal modes (FST4, FST4W)

- **Spec author:** read from the WSJT-X source (GPL-3.0) by the implementer.
- **Sources:** WSJT-X `lib/fst4/genfst4.f90`, `gen_fst4wave.f90`, `get_crc24.f90`, `encode240_101.f90`,
  `encode240_74.f90`, `ldpc_240_101_generator.f90`, `ldpc_240_101_parity.f90`, `ldpc_240_74_generator.f90`,
  `ldpc_240_74_parity.f90`, `fst4sim.f90`, `lib/fst4_decode.f90`, `lib/77bit/packjt77.f90` (type 0.6),
  `models/FrequencyList.cpp` (default dials). See KNOWLEDGE.md § Provenance.

## Implementation status
- **Implemented in:** `crates/ft8` (`modem.rs` modes, framing and codewords; `fst4.rs` codes and
  CRC-24; `decode.rs` the shared FT8 decoder; `message.rs` type 0.6), `plugins/channels/ft8` (mode setting).
- **Done:** FST4 at 15, 30, 60, 120, 300, 900 and 1800 s; FST4W at 120, 300, 900 and 1800 s; WSPR
  Types 1–3 inside type 0.6 (Type 1 packed, all three unpacked). A 1800 s period takes several hundred
  MB while it decodes (the whole-period spectrum).
- **Not implemented:** WSJT-X's coherent bit metrics over 2, 4 and 8 symbols (ours use one symbol, so weak
  signals decode a few dB later than in WSJT-X); FST4W decoding without the CRC (Keff 50 against a list of
  calls heard before); the noise blanker; transmitting.
- **Tests:** `ft8::decode::tests::decodes_fst4_and_fst4w` (FST4-15/60/120 and FST4W-120 in noise),
  `ft8::fst4::tests::*`, `ft8::modem::tests::symbols_hold_sync_and_codeword`,
  `ft8::message::tests::wspr_messages_of_type_0_6`, `sdr_ch_ft8` `decodes_ft8_and_ft4_from_iq` (FST4-15 from IQ),
  demo `fst4_and_fst4w_on_136_khz` (ignored, slow).
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:** none.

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

## Test vectors
The tests encode with our own port of the WSJT-X encoder and decode in noise (FST4W-1800 was also
checked once at −38 dB). WSJT-X publishes sample recordings (GPL-3.0) on its download site under
`samples/FST4+FST4W/`; the ignored `ft8` test `wav` decodes them from a local folder with
`FT8_WAV_DIR` and `FT8_WAV_MODE` (not committed). `210115_0058.wav` as FST4-60 gives
`CQ K9KFR EN71` (+1 dB, 1331 Hz) and `CQ N5TM EL29` (−8 dB, 1101 Hz). The two 1800 s files
(`201230_0300.wav`, `210203_0600.wav`) give nothing in any 900/1800 s mode: their signals are most likely below
what single-symbol metrics reach.

## Open questions
- Coherent block metrics would bring FST4's threshold close to WSJT-X's.
