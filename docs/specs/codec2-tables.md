# Codec 2 tables (3200 and 1600 modes)

Companion to `codec2.md`. Every table here is a set of plain numbers taken from the Codec 2 codebook files (provenance: `KNOWLEDGE.md` § Provenance, row "Codec 2 decoder spec"). All values are frequencies in **Hz** at Fs = 8000 Hz. Convert to radians with ω = f · π / 4000, using π = 3.141592654.

Each table is one-dimensional (vector dimension k = 1). "Entries" is the number of rows m; the field width in bits is log2(m). The index read from the bitstream (after Gray decoding) selects row `index`, counting from 0.

## Implementation status

- **Implemented in:** `crates/sdr-vocoder/src/codec2.rs`. Section 1 is the formula in `dlsp` (D-A: 25·(index + 1) Hz; D-B: 250 + 50·(index − 8) Hz from index 8). Section 2 is `ABS` (start, step, bits per LSP). Section 3 is the constants and the functions `w0_min`, `wo`, `harmonics` and `energy`.
- **Tests:** `codec2.rs` `constants` (ω0,min, L = 79 at index 0 and 10 at index 127), `example_3200` and `example_1600` (the `codec2.md` §13 values, which use sections 1 and 2).
- **Deviations from this file:** none known. **`shortcut:` limits:** none for the tables.

## 1. LSP difference tables (3200 mode)

Ten tables, one per LSP i = 1..10, each 32 entries, 5 bits. Only two distinct shapes are used.

**Table D-A** (used for LSP differences d1, d2, d3, d7, d8, d9, d10; reference files `dlsp1.txt`, `dlsp2.txt`, `dlsp3.txt`, `dlsp7.txt`, `dlsp8.txt`, `dlsp9.txt`, `dlsp10.txt`): 25 · (index + 1) Hz.

| index | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 25 | 50 | 75 | 100 | 125 | 150 | 175 | 200 | 225 | 250 | 275 | 300 | 325 | 350 | 375 | 400 |

| index | 16 | 17 | 18 | 19 | 20 | 21 | 22 | 23 | 24 | 25 | 26 | 27 | 28 | 29 | 30 | 31 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 425 | 450 | 475 | 500 | 525 | 550 | 575 | 600 | 625 | 650 | 675 | 700 | 725 | 750 | 775 | 800 |

**Table D-B** (used for d4, d5, d6; reference files `dlsp4.txt`, `dlsp5.txt`, `dlsp6.txt`): 25 · (index + 1) Hz for index 0..7, then 250 + 50 · (index − 8) Hz for index 8..31.

| index | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 25 | 50 | 75 | 100 | 125 | 150 | 175 | 200 | 250 | 300 | 350 | 400 | 450 | 500 | 550 | 600 |

| index | 16 | 17 | 18 | 19 | 20 | 21 | 22 | 23 | 24 | 25 | 26 | 27 | 28 | 29 | 30 | 31 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 650 | 700 | 750 | 800 | 850 | 900 | 950 | 1000 | 1050 | 1100 | 1150 | 1200 | 1250 | 1300 | 1350 | 1400 |

Summary, in bitstream order:

| Field | d1 | d2 | d3 | d4 | d5 | d6 | d7 | d8 | d9 | d10 |
|---|---|---|---|---|---|---|---|---|---|---|
| Bits | 5 | 5 | 5 | 5 | 5 | 5 | 5 | 5 | 5 | 5 |
| Table | D-A | D-A | D-A | D-B | D-B | D-B | D-A | D-A | D-A | D-A |

Total 50 bits.

## 2. Absolute LSP tables (1600 mode)

Ten tables, one per LSP i = 1..10 (reference files `lsp1.txt` … `lsp10.txt`). Value = start + step · index.

| LSP | Bits | Entries | Start (Hz) | Step (Hz) | Last (Hz) |
|---|---|---|---|---|---|
| 1 | 4 | 16 | 225 | 25 | 600 |
| 2 | 4 | 16 | 325 | 25 | 700 |
| 3 | 4 | 16 | 500 | 50 | 1250 |
| 4 | 4 | 16 | 700 | 100 | 2200 |
| 5 | 4 | 16 | 950 | 100 | 2450 |
| 6 | 4 | 16 | 1100 | 100 | 2600 |
| 7 | 4 | 16 | 1500 | 100 | 3000 |
| 8 | 3 | 8 | 2300 | 100 | 3000 |
| 9 | 3 | 8 | 2500 | 100 | 3200 |
| 10 | 2 | 4 | 2900 | 200 | 3500 |

Total 36 bits. Written out in full:

| LSP | Values (Hz), index 0 first |
|---|---|
| 1 | 225 250 275 300 325 350 375 400 425 450 475 500 525 550 575 600 |
| 2 | 325 350 375 400 425 450 475 500 525 550 575 600 625 650 675 700 |
| 3 | 500 550 600 650 700 750 800 850 900 950 1000 1050 1100 1150 1200 1250 |
| 4 | 700 800 900 1000 1100 1200 1300 1400 1500 1600 1700 1800 1900 2000 2100 2200 |
| 5 | 950 1050 1150 1250 1350 1450 1550 1650 1750 1850 1950 2050 2150 2250 2350 2450 |
| 6 | 1100 1200 1300 1400 1500 1600 1700 1800 1900 2000 2100 2200 2300 2400 2500 2600 |
| 7 | 1500 1600 1700 1800 1900 2000 2100 2200 2300 2400 2500 2600 2700 2800 2900 3000 |
| 8 | 2300 2400 2500 2600 2700 2800 2900 3000 |
| 9 | 2500 2600 2700 2800 2900 3000 3100 3200 |
| 10 | 2900 3100 3300 3500 |

## 3. Scalar quantiser constants (both modes)

| Quantity | Value | Unit |
|---|---|---|
| Sample rate Fs | 8000 | Hz |
| Sub-frame length N | 80 | samples (10 ms) |
| Pitch period range | 20 … 160 | samples |
| ω0,min = 2π/160 (π as 2π = 6.283185307) | 0.039269909 (f32 0.039269909262657166) | rad/sample |
| ω0,max = 2π/20 | 0.31415927 (f32 0.3141592741012573) | rad/sample |
| Wo field | 7 bits, 128 levels, linear | — |
| Wo step (ω0,max − ω0,min)/128 | f32 0.002147573046386242 | rad/sample |
| Energy field | 5 bits, 32 levels, linear in dB | — |
| Energy range | −10 … +40 (step 50/32 = 1.5625) | dB |
| LPC order p | 10 | — |
| DFT size | 512 | points |
| π (as the reference writes it) | 3.141592654 | — |
| 2π (as the reference writes it) | 6.283185307 | — |
